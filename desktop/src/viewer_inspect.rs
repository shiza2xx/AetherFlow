//! Metadata for an exact, saved review revision. No live viewer command is sent.
use crate::{
    assets_catalog, characters, glb, projects,
    workspace::{Review, Slot},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

const MAX_DETAIL: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Card {
    Asset {
        id: String,
        name: String,
        path: PathBuf,
    },
    Character {
        id: String,
        name: String,
        path: PathBuf,
    },
}

impl Card {
    fn open(root: &Path, id: &str) -> Result<Self, String> {
        if assets_catalog::valid_id(id) {
            let catalog = assets_catalog::Catalog::from_stream(projects::open_regular_member(
                root,
                Path::new(assets_catalog::INDEX),
            )?)?;
            let a = catalog
                .get(id)
                .ok_or("Asset card not found in this project.")?;
            Ok(Self::Asset {
                id: a.id.clone(),
                name: a.name.clone(),
                path: a.path(root),
            })
        } else if characters::valid_id(id) {
            let catalog = characters::Catalog::from_stream(projects::open_regular_member(
                root,
                Path::new(characters::INDEX),
            )?)?;
            let c = catalog
                .get(id)
                .ok_or("Character card not found in this project.")?;
            Ok(Self::Character {
                id: c.id.clone(),
                name: c.name.clone(),
                path: c.path(root),
            })
        } else {
            Err("Use a native asset or character card ID.".into())
        }
    }
    fn relative<'a>(&'a self, root: &Path) -> Result<&'a Path, String> {
        let path = match self {
            Self::Asset { path, .. } | Self::Character { path, .. } => path,
        };
        path.strip_prefix(root)
            .map_err(|_| "Review card is outside the project.".into())
    }
    fn label(&self) -> (&str, &str, &str) {
        match self {
            Self::Asset { id, name, .. } => (id, name, "asset"),
            Self::Character { id, name, .. } => (id, name, "character"),
        }
    }
}

pub(crate) fn review(root: &Path, card: &Path) -> Result<Review, String> {
    let relative = card
        .strip_prefix(root)
        .map_err(|_| "Review card is outside the project.")?
        .join(crate::workspace::INDEX);
    match projects::checked(root, &relative)? {
        None => Ok(Review::default()),
        Some(_) => Review::from_stream(projects::open_regular_member(root, &relative)?),
    }
}

pub(crate) fn inspect(
    root: &Path,
    project_id: &str,
    id: &str,
    slot: Slot,
    digest: &str,
) -> Result<Value, String> {
    if !characters::valid_digest(digest) {
        return Err("Pass the exact 64-character revision SHA-256.".into());
    }
    let card = Card::open(root, id)?;
    let relative = card.relative(root)?;
    let saved = review(root, &root.join(relative))?;
    let revision = saved.get(slot).ok_or("That review slot is empty.")?;
    if revision.id() != digest {
        return Err(
            "The requested slot does not match this revision SHA-256. Read its current binding."
                .into(),
        );
    }
    let rel_model = revision.path(relative);
    let stream = projects::open_regular_member(root, &rel_model)?;
    let scene = glb::load_verified_stream(PathBuf::from(&revision.name), stream, digest)?;
    let (active_root, active_info) = projects::inspect_project(root)?;
    if active_root != root
        || active_info.id != project_id
        || Card::open(root, id)? != card
        || review(root, &root.join(relative))?.get(slot) != Some(revision)
    {
        return Err("The card or revision changed during inspection.".into());
    }
    let (id, name, kind) = card.label();
    Ok(json!({
        "scope": "savedReviewRevision", "projectId": project_id,
        "card":{"id":id,"name":name,"kind":kind},
        "revision":{"slot":slot.label(),"sha256":digest,"name":revision.name},
        "geometry":diagnostics(&scene)?,
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Limited<T> {
    count: usize,
    entries: Vec<T>,
    truncated: bool,
}
impl<T> Limited<T> {
    fn new(count: usize, entries: Vec<T>) -> Self {
        Self {
            truncated: count > entries.len(),
            count,
            entries,
        }
    }
}

fn label(name: Option<&str>, fallback: &str) -> String {
    name.map(|s| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(96)
            .collect::<String>()
    })
    .filter(|s| !s.trim().is_empty())
    .unwrap_or_else(|| fallback.to_owned())
}

fn diagnostics(scene: &glb::Scene) -> Result<Value, String> {
    let container = gltf::binary::Glb::from_slice(&scene.bytes)
        .map_err(|_| "Cannot read the verified GLB container.")?;
    let doc = gltf::Gltf::from_slice(&container.json)
        .map_err(|_| "Cannot read verified GLB metadata.")?
        .document;
    let used = scene.parts.iter().map(|p| p.mat).collect::<BTreeSet<_>>();
    let mats = doc
        .materials()
        .take(MAX_DETAIL)
        .map(|m| {
            let pbr = m.pbr_metallic_roughness();
            json!({"index":m.index(),"name":label(m.name(),"Material"),
            "used":m.index().is_some_and(|i| used.contains(&i)),
            "doubleSided":m.double_sided(),
            "channels":{"baseColor":pbr.base_color_texture().is_some(),
                "metallicRoughness":pbr.metallic_roughness_texture().is_some(),
                "normal":m.normal_texture().is_some(),"occlusion":m.occlusion_texture().is_some(),
                "emissive":m.emissive_texture().is_some()}})
        })
        .collect();
    let parts = scene
        .parts
        .iter()
        .take(MAX_DETAIL)
        .enumerate()
        .map(|(i, p)| {
            json!({"index":i,"vertexCount":p.verts.len(),"triangleCount":p.tris.len(),
            "materialIndex":(p.mat<doc.materials().len()).then_some(p.mat)})
        })
        .collect();
    let clips=doc.animations().take(MAX_DETAIL).map(|clip|
        json!({"index":clip.index(),"name":label(clip.name(),"Clip"),"channelCount":clip.channels().count()})).collect();
    Ok(json!({
        "triangleCount":scene.triangles,
        "vertexCount":scene.parts.iter().map(|p| p.verts.len()).sum::<usize>(),
        "jointCount":scene.bones,
        "imageCount":scene.images.len(),
        "bounds":{"unit":"m","space":"default scene at rest","min":scene.min.to_array(),
            "max":scene.max.to_array(),"size":(scene.max-scene.min).to_array()},
        "primitiveParts":Limited::new(scene.parts.len(),parts),
        "meshNodes":Limited::new(scene.nodes.len(),scene.nodes.iter().take(MAX_DETAIL).cloned().collect()),
        "materials":Limited::new(doc.materials().len(),mats),
        "usesDefaultMaterial":used.contains(&doc.materials().len()),
        "declaredClips":Limited::new(doc.animations().len(),clips),
        "playbackVerified":false
    }))
}
