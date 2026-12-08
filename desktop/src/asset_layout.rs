//! Native static modular layouts over immutable set revisions (glTF Y-up, metres).
use crate::{
    asset_sets::{Book, Part, Snapshot},
    assets_catalog::valid_id,
    characters::valid_digest,
    glb::{Primitive, Scene},
    projects::{checked_file, directory, ordinary, reserved_storage, stream},
};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

pub const INDEX: &str = "asset-layouts.json";
const MAX_INDEX: u64 = 4 << 20;
const MAX_LAYOUTS: usize = 96;
const MAX_INSTANCES: usize = 96;
const MAX_PREVIEW_VERTICES: usize = 1_000_000;
const MAX_PREVIEW_TRIANGLES: usize = 450_000;
const MAX_PREVIEW_SOURCE: u64 = 512 << 20;
const MAX_PREVIEW_PIXELS: u64 = 32_000_000;
type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    pub translation: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub scale: f32,
}
impl Default for Transform {
    fn default() -> Self {
        Self {
            translation: [0.; 3],
            rotation_deg: [0.; 3],
            scale: 1.,
        }
    }
}
impl Transform {
    fn valid(&self) -> bool {
        self.translation
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 10000.)
            && self
                .rotation_deg
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 3600.)
            && (0.001..=100.).contains(&self.scale)
    }
    pub fn parse(text: &str) -> R<Self> {
        let v: Vec<f32> = text
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| "Use seven numbers: X Y Z Rx Ry Rz scale.")?;
        let [x, y, z, rx, ry, rz, scale] = v[..] else {
            return Err("Use seven numbers: X Y Z Rx Ry Rz scale.".into());
        };
        let value = Self {
            translation: [x, y, z],
            rotation_deg: [rx, ry, rz],
            scale,
        };
        if value.valid() {
            Ok(value)
        } else {
            Err("Use finite coordinates, rotation within ±3600° and scale 0.001–100.".into())
        }
    }
    pub fn rotation(self) -> Quat {
        let [x, y, z] = self.rotation_deg.map(f32::to_radians);
        Quat::from_rotation_y(y) * Quat::from_rotation_x(x) * Quat::from_rotation_z(z)
    }
    pub fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::splat(self.scale),
            self.rotation(),
            Vec3::from_array(self.translation),
        )
    }
    fn snap(mut self, snap: Snap) -> Self {
        if snap.metres > 0. {
            self.translation = self
                .translation
                .map(|v| (v / snap.metres).round() * snap.metres);
        }
        if snap.angle_deg > 0. {
            self.rotation_deg = self
                .rotation_deg
                .map(|v| (v / snap.angle_deg).round() * snap.angle_deg);
        }
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snap {
    pub metres: f32,
    pub angle_deg: f32,
}
impl Snap {
    fn valid(self) -> bool {
        [0., 0.25, 0.5, 1.].contains(&self.metres) && [0., 15., 45., 90.].contains(&self.angle_deg)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub id: u32,
    pub asset: String,
    pub sha256: String,
    pub transform: Transform,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub set: String,
    pub revision: u64,
    pub snapshot_sha256: String,
    pub snap: Snap,
    next_id: u32,
    pub instances: Vec<Instance>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layouts {
    pub rows: Vec<Layout>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u8,
    layouts: Layouts,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn digest_snapshot(snapshot: &Snapshot) -> R<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(snapshot).map_err(err)?)
    ))
}
fn sync_dir(path: &Path) {
    #[cfg(unix)]
    let _ = File::open(path).and_then(|d| d.sync_all());
    #[cfg(not(unix))]
    let _ = path;
}

impl Layout {
    fn source<'a>(&self, sets: &'a Book) -> R<&'a Snapshot> {
        let snap = sets.snapshot(&self.set, self.revision)?;
        if digest_snapshot(snap)? != self.snapshot_sha256 {
            return Err("The pinned set revision no longer matches this layout.".into());
        }
        let mut ids = HashSet::new();
        if self.next_id == 0
            || self.instances.len() > MAX_INSTANCES
            || !self.snap.valid()
            || self.instances.iter().any(|i| {
                i.id == 0
                    || i.id >= self.next_id
                    || !ids.insert(i.id)
                    || !valid_id(&i.asset)
                    || !valid_digest(&i.sha256)
                    || !i.transform.valid()
                    || !snap
                        .parts
                        .iter()
                        .any(|p| p.asset == i.asset && p.sha256 == i.sha256)
            })
        {
            return Err(
                "Layout contains an invalid transform, instance or frozen asset binding.".into(),
            );
        }
        Ok(snap)
    }
    pub fn instance(&self, id: u32) -> Option<&Instance> {
        self.instances.iter().find(|i| i.id == id)
    }

    pub fn preview(&self, root: &Path) -> R<Scene> {
        let sets = Book::open(root)?;
        let snap = self.source(&sets)?;
        if self.instances.is_empty() {
            return Err("Place an asset before previewing the scene.".into());
        }
        let mut scene = Scene {
            name: sets.get(&self.set)?.name.clone(),
            parts: vec![],
            materials: vec![],
            images: vec![],
            image_keys: vec![],
            nodes: vec![],
            triangles: 0,
            bones: 0,
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
            bytes: Arc::new(vec![]),
        };
        let mut loaded = BTreeMap::<String, (Scene, usize)>::new();
        let mut vertices = 0usize;
        let mut bytes = 0u64;
        let mut pixels = 0u64;
        for i in &self.instances {
            let part = snap.parts.iter().find(|p| p.asset == i.asset).unwrap();
            if !loaded.contains_key(&i.sha256) {
                bytes += part.bytes;
                if bytes > MAX_PREVIEW_SOURCE {
                    return Err("Scene exceeds the 512 MiB input budget for live preview.".into());
                }
                let mesh = part.preview(root)?;
                pixels += mesh
                    .images
                    .iter()
                    .map(|im| u64::from(im.width()) * u64::from(im.height()))
                    .sum::<u64>();
                if pixels > MAX_PREVIEW_PIXELS {
                    return Err("Scene exceeds the decoded texture budget for live preview.".into());
                }
                require_static(&mesh, &part.name)?;
                let img_offset = scene.images.len();
                let mat_offset = scene.materials.len();
                scene.images.extend(mesh.images.iter().cloned());
                scene.image_keys.extend(&mesh.image_keys);
                let tex = |mut t: crate::glb::Tex| {
                    t.image += img_offset;
                    t
                };
                scene
                    .materials
                    .extend(mesh.materials.iter().cloned().map(|mut m| {
                        m.albedo = m.albedo.map(tex);
                        m.normal = m.normal.map(|(t, k)| (tex(t), k));
                        m.mr = m.mr.map(tex);
                        m.occlusion = m.occlusion.map(|(t, k)| (tex(t), k));
                        m.emissive = m.emissive.map(tex);
                        m
                    }));
                loaded.insert(i.sha256.clone(), (mesh, mat_offset));
            }
            let (mesh, mat) = &loaded[&i.sha256];
            vertices += mesh.parts.iter().map(|p| p.verts.len()).sum::<usize>();
            scene.triangles += mesh.triangles;
            if vertices > MAX_PREVIEW_VERTICES || scene.triangles > MAX_PREVIEW_TRIANGLES {
                return Err("Layout exceeds the combined 3D preview budget. Reduce its mesh density or instance count.".into());
            }
            let m = i.transform.matrix();
            let q = i.transform.rotation();
            for p in &mesh.parts {
                let verts = p
                    .verts
                    .iter()
                    .map(|v| {
                        let mut w = *v;
                        w.pos = m.transform_point3(v.pos);
                        w.normal = q * v.normal;
                        w.tangent = (q * v.tangent.truncate()).extend(v.tangent.w);
                        scene.min = scene.min.min(w.pos);
                        scene.max = scene.max.max(w.pos);
                        w
                    })
                    .collect();
                scene.parts.push(Primitive {
                    owner: None,
                    verts,
                    tris: p.tris.clone(),
                    mat: mat + p.mat,
                });
            }
            scene.nodes.push(format!("#{:02} {}", i.id, part.name));
        }
        Ok(scene)
    }
}

impl Layouts {
    pub fn open(root: &Path) -> R<Self> {
        let path = root.join(INDEX);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() && ordinary(&m) => (),
            Ok(_) => return Err("Unsafe asset layout index.".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(err(e)),
        }
        let mut bytes = vec![];
        File::open(path)
            .map_err(err)?
            .take(MAX_INDEX + 1)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Asset layout index exceeds size limit.".into());
        }
        let m: Manifest = serde_json::from_slice(&bytes).map_err(err)?;
        if m.format != 1 {
            return Err("Unknown layout format.".into());
        }
        m.layouts.validate(&Book::open(root)?)?;
        Ok(m.layouts)
    }

    fn validate(&self, sets: &Book) -> R<()> {
        if self.rows.len() > MAX_LAYOUTS {
            return Err("Too many stored layouts.".into());
        }
        let mut keys = HashSet::new();
        for r in &self.rows {
            if !keys.insert((&r.set, r.revision)) {
                return Err("Duplicate layout for frozen revision.".into());
            }
            r.source(sets)?;
        }
        Ok(())
    }
    fn lock(&self, root: &Path) -> R<File> {
        directory(root)?;
        let p = root.join(".asset-layouts.lock");
        if let Ok(m) = fs::symlink_metadata(&p)
            && (!ordinary(&m) || !m.is_file())
        {
            return Err("Unsafe asset layout lock.".into());
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(p)
            .map_err(err)?;
        lock.try_lock()
            .map_err(|e| format!("Asset layouts are busy: {e}"))?;
        if Self::open(root)? != *self {
            return Err("Layouts changed. Reload the layout before saving.".into());
        }
        Ok(lock)
    }
    fn save(&self, root: &Path, sets: &Book) -> R<()> {
        self.validate(sets)?;
        let mut tmp = tempfile::NamedTempFile::new_in(root).map_err(err)?;
        serde_json::to_writer_pretty(
            tmp.as_file_mut(),
            &Manifest {
                format: 1,
                layouts: self.clone(),
            },
        )
        .map_err(err)?;
        if tmp.as_file().metadata().map_err(err)?.len() > MAX_INDEX {
            return Err("Asset layout index exceeds size limit.".into());
        }
        tmp.as_file().sync_all().map_err(err)?;
        tmp.persist(root.join(INDEX)).map_err(err)?;
        sync_dir(root);
        Ok(())
    }
    pub fn get(&self, set: &str, rev: u64) -> Option<&Layout> {
        self.rows.iter().find(|l| l.set == set && l.revision == rev)
    }
    pub fn edit(&self, root: &Path, set: &str, revision: u64, job: Edit) -> R<(Self, Option<u32>)> {
        let _lock = self.lock(root)?;
        let sets = Book::open(root)?;
        let snap = sets.snapshot(set, revision)?;
        let mut next = self.clone();
        let index = match next
            .rows
            .iter()
            .position(|l| l.set == set && l.revision == revision)
        {
            Some(i) => i,
            None => {
                next.rows.push(Layout {
                    set: set.into(),
                    revision,
                    snapshot_sha256: digest_snapshot(snap)?,
                    snap: Snap::default(),
                    next_id: 1,
                    instances: vec![],
                });
                next.rows.len() - 1
            }
        };
        let row = &mut next.rows[index];
        let selection = match job {
            Edit::SetSnap(snap) => {
                if !snap.valid() {
                    return Err("Unsupported snapping interval.".into());
                }
                row.snap = snap;
                None
            }
            Edit::Remove(id) => {
                let i = row
                    .instances
                    .iter()
                    .position(|i| i.id == id)
                    .ok_or("Instance is no longer in this layout.")?;
                row.instances.remove(i);
                row.instances
                    .get(i)
                    .or_else(|| row.instances.last())
                    .map(|i| i.id)
            }
            Edit::Transform(id, t) => {
                if !t.valid() {
                    return Err("Invalid transform.".into());
                }
                let t = t.snap(row.snap);
                row.instances
                    .iter_mut()
                    .find(|i| i.id == id)
                    .ok_or("Instance is no longer in this layout.")?
                    .transform = t;
                Some(id)
            }
            Edit::Add(asset) => {
                let part = snap
                    .parts
                    .iter()
                    .find(|p| p.asset == asset)
                    .ok_or("Asset is not in this frozen revision.")?;
                if !row.instances.iter().any(|i| i.sha256 == part.sha256) {
                    require_static(&part.preview(root)?, &part.name)?;
                }
                Some(add(row, part, Transform::default())?)
            }
            Edit::Duplicate(id) => {
                let src = row
                    .instance(id)
                    .ok_or("Instance is no longer in this layout.")?
                    .clone();
                let part = snap.parts.iter().find(|p| p.asset == src.asset).unwrap();
                // Exact duplicate; the editor selects it immediately for placement.
                Some(add(row, part, src.transform)?)
            }
        };
        next.save(root, &sets)?;
        Ok((next, selection))
    }

    pub fn export(&self, root: &Path, set: &str, rev: u64, target: &Path) -> R<PathBuf> {
        let target = directory(target)?;
        if target.starts_with(directory(root)?) || reserved_storage(&target) {
            return Err("Choose a folder outside the source project and its backups.".into());
        }
        let _lock = self.lock(root)?;
        let sets = Book::open(root)?;
        let row = self
            .get(set, rev)
            .ok_or("Create the native layout first.")?;
        let snap = row.source(&sets)?;
        if row.instances.is_empty() {
            return Err("Place assets before exporting a layout.".into());
        }
        let staged = tempfile::Builder::new()
            .prefix(".Asset-Layout-")
            .tempdir_in(&target)
            .map_err(err)?;
        let assets = staged.path().join("assets");
        fs::create_dir(&assets).map_err(err)?;
        let mut seen = HashSet::new();
        let mut sources = vec![];
        for p in snap
            .parts
            .iter()
            .filter(|p| row.instances.iter().any(|i| i.asset == p.asset))
        {
            let name = format!("{}.glb", p.sha256);
            if seen.insert(&p.sha256) {
                let rel = p.relative();
                let (input, len) = checked_file(root, &rel)?;
                if len != p.bytes {
                    return Err(format!("{}: frozen GLB size mismatch.", p.name));
                }
                let path = assets.join(&name);
                let mut dst = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&path)
                    .map_err(err)?;
                let (_, sha) = stream(input, &mut dst, len)?;
                if sha != p.sha256 {
                    return Err(format!("{}: frozen GLB checksum mismatch.", p.name));
                }
                dst.sync_all().map_err(err)?;
                let (_, after) = stream(File::open(&path).map_err(err)?, io::sink(), len)?;
                if after != p.sha256 {
                    return Err("Copied GLB failed verification.".into());
                }
            }
            sources.push(json!({"asset":p.asset,"sha256":p.sha256,"bytes":p.bytes,"name":p.name,"path":format!("assets/{name}")}));
        }
        let instances: Vec<_> = row
            .instances
            .iter()
            .map(|i| {
                json!({
                    "id":i.id,"asset":i.asset,"sha256":i.sha256,"transform":i.transform,
                    "matrix_column_major":i.transform.matrix().to_cols_array()
                })
            })
            .collect();
        let f = File::create(staged.path().join("scene-layout.json")).map_err(err)?;
        serde_json::to_writer_pretty(&f,&json!({
            "format":1,"type":"aetherflow-static-layout","layout_only":true,
            "handedness":"right","up":"+Y","units":"metres",
            "pivot":"source glTF scene origin","origin":[0,0,0],"rotation_order":"Y * X * Z (degrees)",
            "set":{"id":row.set,"name":sets.get(set)?.name,"revision":rev,"snapshot_sha256":row.snapshot_sha256},
            "snap":row.snap,"sources":sources,"instances":instances
        })).map_err(err)?;
        f.sync_all().map_err(err)?;
        sync_dir(&assets);
        publish_package(staged, &target)
    }

    pub fn export_scene_glb(&self, root: &Path, set: &str, rev: u64, target: &Path) -> R<PathBuf> {
        let target = directory(target)?;
        if target.starts_with(directory(root)?) || reserved_storage(&target) {
            return Err("Choose a folder outside the source project and its backups.".into());
        }
        let _lock = self.lock(root)?;
        let sets = Book::open(root)?;
        let row = self
            .get(set, rev)
            .ok_or("Create the native layout first.")?;
        let snap = row.source(&sets)?;
        if row.instances.is_empty() {
            return Err("Place assets before exporting a combined scene.".into());
        }
        let staged = tempfile::Builder::new()
            .prefix(".Asset-Scene-")
            .tempdir_in(&target)
            .map_err(err)?;
        let name = &sets.get(set)?.name;
        let audit = crate::layout_glb::write_checked(
            root,
            row,
            snap,
            name,
            &staged.path().join("scene.glb"),
        )?;
        let layout_sha256 = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(row).map_err(err)?)
        );
        let f = File::create(staged.path().join("scene-verification.json")).map_err(err)?;
        serde_json::to_writer_pretty(
            &f,
            &json!({
                "format":1,"kind":"aetherflow-combined-static-glb","scene":"scene.glb",
                "set":{"id":set,"name":name,"revision":rev,"snapshot_sha256":row.snapshot_sha256},
                "layout_sha256":layout_sha256,"audit":audit
            }),
        )
        .map_err(err)?;
        f.sync_all().map_err(err)?;
        publish_package(staged, &target)
    }
}

pub(crate) fn publish_package(staged: tempfile::TempDir, target: &Path) -> R<PathBuf> {
    sync_dir(staged.path());
    let name = staged
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Missing staged package name.")?
        .trim_start_matches('.');
    let path = target.join(name);
    if path.try_exists().map_err(err)? {
        return Err("Package already exists at the destination.".into());
    }
    fs::rename(staged.path(), &path).map_err(err)?;
    let _ = staged.keep();
    sync_dir(target);
    Ok(path)
}

fn require_static(scene: &Scene, name: &str) -> R<()> {
    let doc = gltf::Gltf::from_slice(&scene.bytes).map_err(err)?;
    if scene.bones != 0 || doc.skins().len() != 0 || doc.animations().len() != 0 {
        return Err(format!(
            "{name}: use a static GLB without rigs or animation in a modular layout."
        ));
    }
    Ok(())
}

fn add(row: &mut Layout, p: &Part, transform: Transform) -> R<u32> {
    if row.instances.len() >= MAX_INSTANCES {
        return Err("A scene can have at most 96 instances.".into());
    }
    let id = row.next_id;
    row.next_id = row
        .next_id
        .checked_add(1)
        .ok_or("Layout instance ID limit reached.")?;
    row.instances.push(Instance {
        id,
        asset: p.asset.clone(),
        sha256: p.sha256.clone(),
        transform,
    });
    Ok(id)
}

pub enum Edit {
    Add(String),
    Duplicate(u32),
    Remove(u32),
    Transform(u32, Transform),
    SetSnap(Snap),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{
            Catalog, Kind,
            tests::{input, triangle},
        },
        projects::Library,
    };

    #[test]
    fn layout_pins_reusable_static_sources_and_preserves_pose_in_preview_export_and_backup() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::at(t.path().join("app"));
        let project = lib.create("Castle").unwrap();
        let root = &project.root;
        let a = input(t.path(), "Lantern.glb", &triangle(1.), Kind::Prop);
        let b = input(t.path(), "Arch.glb", &triangle(2.), Kind::Modular);
        let (catalog, states) = Catalog::default().import_batch(root, &[a, b]).unwrap();
        let a = catalog.entries[0].id.clone();
        let b = catalog.entries[1].id.clone();
        let catalog = catalog
            .approve(root, &a, states[&a].current.as_ref().unwrap().id())
            .unwrap()
            .approve(root, &b, states[&b].current.as_ref().unwrap().id())
            .unwrap();
        let (sets, id) = Book::default().create(root, "Gate").unwrap();
        let sets = sets
            .toggle(root, &id, &a)
            .unwrap()
            .toggle(root, &id, &b)
            .unwrap();
        let sets = sets.freeze(root, &catalog, &id).unwrap();

        let clean = Layouts::open(root).unwrap();
        let (layout, first) = clean.edit(root, &id, 1, Edit::Add(a.clone())).unwrap();
        let first = first.unwrap();
        assert!(clean.edit(root, &id, 1, Edit::Add(a.clone())).is_err());
        let (layout, _) = layout
            .edit(
                root,
                &id,
                1,
                Edit::SetSnap(Snap {
                    metres: 0.25,
                    angle_deg: 15.,
                }),
            )
            .unwrap();
        let t1 = Transform::parse("1.01 0.12 -0.36 0 92 0 2").unwrap();
        let (layout, _) = layout
            .edit(root, &id, 1, Edit::Transform(first, t1))
            .unwrap();
        let first_transform = layout
            .get(&id, 1)
            .unwrap()
            .instance(first)
            .unwrap()
            .transform;
        assert_eq!(first_transform.translation, [1., 0., -0.25]);
        assert_eq!(first_transform.rotation_deg, [0., 90., 0.]);
        let (layout, second) = layout.edit(root, &id, 1, Edit::Duplicate(first)).unwrap();
        let second = second.unwrap();
        assert_ne!(first, second);
        let t2 = Transform::parse("-3 0.5 0 0 0 0 1").unwrap();
        let (layout, _) = layout
            .edit(root, &id, 1, Edit::Transform(second, t2))
            .unwrap();
        let (layout, third) = layout.edit(root, &id, 1, Edit::Add(b.clone())).unwrap();
        let third = third.unwrap();
        assert!(Transform::parse("0 0 0 0 0 0 -1").is_err());
        assert!(Transform::parse("NaN 0 0 0 0 0 1").is_err());
        assert!(
            layout
                .edit(root, &id, 1, Edit::Add("nonexistent".into()))
                .is_err()
        );
        let row = layout.get(&id, 1).unwrap();
        let scene = row.preview(root).unwrap();
        assert_eq!(scene.triangles, 3);
        assert!(scene.bytes.is_empty());
        assert_eq!(scene.parts.len(), 3);
        let xaxis = scene.parts[0]
            .verts
            .iter()
            .map(|v| v.pos)
            .fold(f32::INFINITY, |s, v| s.min(v.z));
        assert!((xaxis + 2.25).abs() < 1e-5);
        assert!(
            scene.parts[0]
                .verts
                .iter()
                .all(|v| (v.pos.x - 1.).abs() < 1e-5)
        );
        assert!(
            scene.parts[1]
                .verts
                .iter()
                .any(|v| v.pos.abs_diff_eq(Vec3::new(-3., 0.5, 0.), 1e-5))
        );
        assert_eq!(scene.parts[0].tris, scene.parts[1].tris);
        assert_eq!(scene.parts[0].mat, scene.parts[1].mat);
        assert_ne!(scene.parts[0].mat, scene.parts[2].mat);
        assert_eq!(row.instance(third).unwrap().asset, b);

        let next = sets
            .toggle(root, &id, &b)
            .unwrap()
            .freeze(root, &catalog, &id)
            .unwrap();
        assert!(
            next.snapshot(&id, 2)
                .unwrap()
                .parts
                .iter()
                .all(|p| p.asset != b)
        );
        assert!(Layouts::open(root).unwrap().get(&id, 2).is_none());
        let target = t.path().join("packages");
        fs::create_dir(&target).unwrap();
        let out = layout.export(root, &id, 1, &target).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("scene-layout.json")).unwrap()).unwrap();
        assert_eq!(manifest["set"]["revision"], 1);
        assert_eq!(manifest["sets"], serde_json::Value::Null);
        assert_eq!(manifest["layout_only"], true);
        assert_eq!(manifest["origin"], json!([0, 0, 0]));
        assert_eq!(manifest["up"], "+Y");
        assert_eq!(manifest["sources"].as_array().unwrap().len(), 2);
        assert_eq!(manifest["instances"].as_array().unwrap().len(), 3);
        let matrix: Vec<f32> =
            serde_json::from_value(manifest["instances"][0]["matrix_column_major"].clone())
                .unwrap();
        assert!(
            Mat4::from_cols_slice(&matrix)
                .transform_point3(Vec3::X)
                .abs_diff_eq(Vec3::new(1., 0., -2.25), 1e-5)
        );
        assert_eq!(fs::read_dir(out.join("assets")).unwrap().count(), 2);
        assert_eq!(
            fs::read(out.join(manifest["sources"][0]["path"].as_str().unwrap())).unwrap(),
            triangle(1.)
        );
        assert_eq!(
            fs::read(out.join(manifest["sources"][1]["path"].as_str().unwrap())).unwrap(),
            triangle(2.)
        );
        let combined = layout.export_scene_glb(root, &id, 1, &target).unwrap();
        let checked = crate::glb::load_reusing(&combined.join("scene.glb"), None).unwrap();
        assert_eq!(checked.triangles, 3);
        let audit: serde_json::Value =
            serde_json::from_slice(&fs::read(combined.join("scene-verification.json")).unwrap())
                .unwrap();
        assert_eq!(audit["audit"]["source_meshes"], 2);
        assert_eq!(audit["audit"]["placements"].as_array().unwrap().len(), 3);
        assert_eq!(
            audit["audit"]["scene_sha256"],
            format!("{:x}", Sha256::digest(&*checked.bytes))
        );
        assert_eq!(audit["audit"]["reopened"], true);
        assert_eq!(audit["set"]["revision"], 1);
        let snap = lib.backup(&project, None).unwrap();
        let restored = lib.restore(&snap).unwrap();
        let restored_layout = Layouts::open(&restored.root).unwrap();
        assert_eq!(restored_layout, layout);
        assert_eq!(
            restored_layout
                .get(&id, 1)
                .unwrap()
                .preview(&restored.root)
                .unwrap()
                .triangles,
            3
        );
        let (changed, selection) = layout.edit(root, &id, 1, Edit::Remove(first)).unwrap();
        assert_eq!(selection, Some(second));
        assert!(changed.get(&id, 1).unwrap().instance(first).is_none());
        assert!(layout.export(root, &id, 1, &target).is_err());

        let corrupt = next.snapshot(&id, 1).unwrap().parts[0].relative();
        let mut bytes = fs::read(root.join(&corrupt)).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(root.join(&corrupt), bytes).unwrap();
        assert!(changed.get(&id, 1).unwrap().preview(root).is_err());
        assert!(
            changed
                .export(root, &id, 1, &target)
                .unwrap_err()
                .contains("checksum")
        );
        assert!(changed.export_scene_glb(root, &id, 1, &target).is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 2);
    }
}
