//! Portable, native Character brush drafts, keyed to the exact approved BLEND
//! and packed map. The app never applies a mask just by saving a stroke.
use super::{rig::RigMcpScope, *};
use crate::{characters, projects, workbench::{self,MapRequest}, workbench_brush::{self,Stroke}};
use std::collections::HashSet;

#[path="character_brush_wire.rs"]
mod wire;
pub(crate) use wire::{CharacterBrushQuery,read_drafts,resolve_current_draft};

pub(crate) const INDEX_FILE: &str = "workbench-character-brush.json";
const LOCK:&str=".workbench-character-brush.lock";
const MAX_BOOK_BYTES:usize=8*1024*1024;
const MAX_DRAFTS:usize=128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct Key {
    character: String,
    model: String,
    map: MapRequest,
}
impl Key {
    fn source_file(&self) -> PathBuf {
        Path::new("characters").join(&self.character).join(FILES).join(format!("{}.blend",self.model))
    }
    fn valid(&self) -> bool {
        characters::valid_id(&self.character) && valid_digest(&self.model)
            && self.map.bounded() && self.map.source_digest()==self.model
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    key: Key,
    strokes: Vec<Stroke>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    format: u8,
    revision: u64,
    drafts: Vec<Draft>,
}
impl Default for Index {
    fn default()->Self {Self{format:1,revision:0,drafts:Vec::new()}}
}
impl Index {
    fn validate(&self) -> R<()> {
        let mut seen=HashSet::new();
        let mut total=0usize;
        if self.format!=1||self.drafts.len()>MAX_DRAFTS {return Err("Invalid Character brush draft index.".into());}
        for row in &self.drafts {
            if !row.key.valid() || !seen.insert((&row.key.character,&row.key.model,&row.key.map))
                || !(1..=workbench_brush::MAX_STROKES).contains(&row.strokes.len()) {
                return Err("A Character brush draft is invalid or duplicated.".into());
            }
            let size=(row.key.map.width,row.key.map.height);
            if row.strokes.iter().any(|s|!s.valid(size)) {
                return Err("A Character brush stroke no longer matches the original image.".into());
            }
            let count:usize=row.strokes.iter().map(|s|s.points.len()).sum();
            if count>workbench_brush::MAX_MAP_POINTS {
                return Err("A Character map has too many saved brush points.".into());
            }
            total=total.checked_add(count).ok_or("Character draft point limit reached.")?;
        }
        if total>workbench_brush::MAX_PROJECT_POINTS {
            return Err("The Character brush draft project is full.".into());
        }
        Ok(())
    }
    fn load(root:&Path)->R<Self> {
        let rel=Path::new(INDEX_FILE);
        if projects::checked(root,rel)?.is_none() {return Ok(Self::default());}
        let mut bytes=Vec::new();
        projects::open_regular_member(root,rel)?.take((MAX_BOOK_BYTES+1) as u64)
            .read_to_end(&mut bytes).map_err(err)?;
        if bytes.len()>MAX_BOOK_BYTES {return Err("The Character brush draft index is too large.".into());}
        let index:Self=serde_json::from_slice(&bytes).map_err(err)?;
        index.validate()?;
        Ok(index)
    }
}

#[derive(Clone)]
pub(crate) struct CharacterBrushBook {
    root: PathBuf,
    project: String,
    revision: u64,
    key: Key,
    source_stamp: fs::Metadata,
    index: Index,
}
impl CharacterBrushBook {
    pub(crate) fn load(root:&Path,project:&str,character:&str,revision:u64,model:&str,map:&MapRequest)->R<Self> {
        let key=Key{character:character.into(),model:model.into(),map:map.clone()};
        if !key.valid() {return Err("Use the exact Character packed map.".into());}
        let scope=RigMcpScope::new(root,project,character,revision)?;
        let (refs,route)=scope.load()?;
        if route.character_workbench_source_id()!=Some(model) || route.pending_character_correction().is_some() {
            return Err("Reopen the exact approved Character texture model first.".into());
        }
        let (artifact,_)=route.texture_base().ok_or("Cannot find the approved Character texture model.")?;
        let stamp=scope.verify(artifact,io::sink(),"Character brush source BLEND")?;
        workbench::verify_map_source(&root.join(key.source_file()),map)?;
        scope.recheck(&refs,&route,&[(artifact,stamp.clone())])?;
        Ok(Self{root:root.into(),project:project.into(),revision,key,source_stamp:stamp,index:Index::load(root)?})
    }

    pub(crate) fn map_request(&self)->&MapRequest {&self.key.map}

    pub(crate) fn strokes(&self) -> &[Stroke] {
        self.index.drafts.iter().find(|d|d.key==self.key).map(|d|d.strokes.as_slice()).unwrap_or_default()
    }

    pub(crate) fn append(
        &self,
        stroke:Stroke,
        shown:(u32,u32),
    ) -> R<(Self,Option<image::RgbaImage>)> {
        let size=(self.key.map.width,self.key.map.height);
        if !stroke.valid(size) {return Err("Select brush points inside the original image.".into());}
        let mut next=self.index.clone();
        let i=next.drafts.iter().position(|d|d.key==self.key).unwrap_or(next.drafts.len());
        if i==next.drafts.len(){next.drafts.push(Draft{key:self.key.clone(),strokes:vec![]});}
        next.drafts[i].strokes.push(stroke);
        next.revision=next.revision.checked_add(1).ok_or("Character brush revision limit reached.")?;
        next.validate()?;
        let rgba=workbench_brush::overlay(size,shown,&next.drafts[i].strokes)?;
        self.with_exact_book(|| {
            let encoded=serde_json::to_vec_pretty(&next).map_err(err)?;
            if encoded.len()>MAX_BOOK_BYTES {return Err("The Character brush draft index is too large.".into());}
            projects::write_json(&self.root,INDEX_FILE,&next,false)?;
            Ok(())
        })?;
        let updated=Self{index:next,..self.clone()};
        Ok((updated,rgba))
    }

    pub(crate) fn matches(&self, root:&Path, project:&str, character:&str, revision:u64,
        artifact:&str, material:&str, role:workbench::MapRole, digest:&str) -> bool {
        self.root==root && self.project==project && self.revision==revision
            && self.key.character==character && self.key.model==artifact
            && self.key.map.material==material && self.key.map.channel==role
            && self.key.map.payload_sha256==digest
    }

    /// Caller already holds the Character route locks in the standard order.
    pub(crate) fn same_snapshot(&self, other:&Self)->bool {
        self.root==other.root && self.project==other.project && self.revision==other.revision
            && self.key==other.key && self.index==other.index
    }

    pub(crate) fn shares_index_snapshot(&self, other:&Self)->bool {
        self.root==other.root && self.project==other.project && self.revision==other.revision
            && self.key.character==other.key.character && self.key.model==other.key.model
            && self.index==other.index
    }

    pub(crate) fn with_index_guard<T>(&self, publish: impl FnOnce()->R<T>)->R<T> {
        let _book_lock=projects::lease(&self.root,LOCK)?;
        if Index::load(&self.root)?!=self.index {
            return Err("The saved Character brush draft changed. Reopen this map.".into());
        }
        publish()
    }

    pub(crate) fn with_exact_book<T>(&self, action:impl FnOnce()->R<T>)->R<T> {
        let scope=RigMcpScope::new(&self.root,&self.project,&self.key.character,self.revision)?;
        let (refs,route)=scope.load()?;
        if route.character_workbench_source_id()!=Some(self.key.model.as_str()) || route.pending_character_correction().is_some() {
            return Err("The Character texture source changed. Reopen Workbench.".into());
        }
        let (artifact,_)=route.texture_base().ok_or("Cannot find the approved Character texture model.")?;
        let pin=super::staged_return::Scope::new(&self.root,&self.project,&self.project,&self.key.character,self.revision,&refs)?;
        let _locks=pin.lock_for_commit(&route)?;
        self.with_index_guard(|| {
            scope.recheck(&refs,&route,&[(artifact,self.source_stamp.clone())])?;
            action()
        })
    }
}

pub(crate) fn backup_files(root:&Path)->R<Vec<(PathBuf,String)>> {
    let book=Index::load(root)?;
    let mut files=std::collections::BTreeMap::new();
    if book.drafts.is_empty() {return Ok(Vec::new());}
    let catalog=characters::Catalog::open(root)?;
    for draft in book.drafts {
        if catalog.get(&draft.key.character).is_none()
            && !catalog.archived_entries().any(|card|card.id==draft.key.character)
        {
            return Err("A Character brush draft belongs to an unknown card.".into());
        }
        let path=draft.key.source_file();
        let digest=draft.key.model.clone();
        if let Some(old)=files.insert(path,digest.clone()) && old!=digest {
            return Err("Ambiguous Character brush source in backup.".into());
        }
    }
    Ok(files.into_iter().collect())
}
