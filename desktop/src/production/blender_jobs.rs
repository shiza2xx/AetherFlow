//! Local-only receipts for actual native Character FBX/OBJ jobs.
//! A retained spawn event alone is never proof that a process is still alive.
use super::R;
use crate::{characters, projects};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs, io::{self, Read},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const MAX_JOBS: usize = 2048;
const MAX_EVENT_BYTES: u64 = 8192;
const MAX_MANIFEST_BYTES: u64 = 512 * 1024;
const STORE_ERROR: &str = "The native Blender job history could not be verified.";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Format { Fbx, Obj }
impl Format {
    fn model(self) -> &'static str {
        match self { Self::Fbx => "character.fbx", Self::Obj => "character.obj" }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Start {
    format_version: u32,
    id: Uuid,
    project_id: String,
    character_id: String,
    character_generation: u64,
    revision: u64,
    approved_glb_sha256: String,
    format: Format,
    started_at_unix_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct End {
    format_version: u32,
    id: Uuid,
    completed_at_unix_ms: u64,
    state: Outcome,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case", deny_unknown_fields)]
enum Outcome {
    Finished { #[serde(rename = "manifestSha256")] manifest_sha256: String },
    Failed,
    Cancelled,
}

pub(crate) struct Journal { project: String, app_data: PathBuf, key: String }

pub(crate) struct Pending { journal: Journal, start: Start, folder: Option<PathBuf> }

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok()
        .and_then(|elapsed| elapsed.as_millis().try_into().ok()).unwrap_or(0)
}

fn digest(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn child_dir(parent: &Path, name: &str, create: bool) -> R<Option<PathBuf>> {
    let relative = Path::new(name);
    let target = parent.join(relative);
    match projects::checked(parent, relative).map_err(|_| STORE_ERROR)? {
        Some(m) if m.is_dir() => (),
        Some(_) => return Err(STORE_ERROR.into()),
        None if !create => return Ok(None),
        None => {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)] {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&target) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err(STORE_ERROR.into()),
            }
        }
    }
    if !projects::checked(parent, relative).map_err(|_| STORE_ERROR)?
        .is_some_and(|m| m.is_dir())
    {
        return Err(STORE_ERROR.into());
    }
    Ok(Some(target))
}

fn write_event<T: Serialize>(folder: &Path, name: &str, value: &T) -> R<()> {
    let out = tempfile::Builder::new().prefix(".event-").tempfile_in(folder).map_err(|_| STORE_ERROR)?;
    serde_json::to_writer(out.as_file(), value).map_err(|_| STORE_ERROR)?;
    out.as_file().sync_all().map_err(|_| STORE_ERROR)?;
    out.persist_noclobber(folder.join(name)).map_err(|_| STORE_ERROR)?;
    projects::sync_dir(folder);
    Ok(())
}

fn read_event<T: serde::de::DeserializeOwned>(folder: &Path, name: &str) -> R<Option<T>> {
    let relative = Path::new(name);
    if projects::checked(folder, relative).map_err(|_| STORE_ERROR)?.is_none() { return Ok(None); }
    let (file, len) = projects::checked_file(folder, relative).map_err(|_| STORE_ERROR)?;
    if len == 0 || len > MAX_EVENT_BYTES { return Err(STORE_ERROR.into()); }
    let mut raw=Vec::with_capacity(len as usize);
    file.take(MAX_EVENT_BYTES+1).read_to_end(&mut raw).map_err(|_| STORE_ERROR)?;
    if raw.len() as u64 != len {return Err(STORE_ERROR.into());}
    serde_json::from_slice(&raw).map(Some).map_err(|_| STORE_ERROR.into())
}

impl Journal {
    pub(crate) fn native(root: &Path, project: &str) -> R<Self> {
        let app_data = crate::workspace::default_root().and_then(|p|p.parent().map(Path::to_owned))
            .ok_or(STORE_ERROR)?;
        Self::at(root, project, app_data)
    }

    fn at(root: &Path, project: &str, app_data: PathBuf) -> R<Self> {
        let (root, info) = projects::inspect_project(root).map_err(|_| STORE_ERROR)?;
        if project != info.id || !projects::valid_id(project) {
            return Err("The requested project does not match this session.".into());
        }
        let mut h = Sha256::new();
        h.update(b"aetherflow/native-blender-job-ledger/v1\0");
        h.update(project.as_bytes());
        h.update([0]);
        h.update(root.as_os_str().as_encoded_bytes());
        Ok(Self { project:project.into(), app_data, key:format!("{:x}",h.finalize()) })
    }

    fn shelf(&self, create: bool) -> R<Option<PathBuf>> {
        if !create {
            match fs::symlink_metadata(&self.app_data) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err(STORE_ERROR.into()),
                Ok(_) => (),
            }
        } else {
            fs::create_dir_all(&self.app_data).map_err(|_| STORE_ERROR)?;
        }
        let base = projects::directory(&self.app_data).map_err(|_| STORE_ERROR)?;
        let Some(store) = child_dir(&base, "BlenderJobHistory", create)? else {return Ok(None)};
        child_dir(&store, &self.key, create)
    }

    pub(crate) fn plan(
        self, card: &str, generation: u64, revision: u64, sha: &str, format: Format,
    ) -> R<Pending> {
        self.plan_with_id(Uuid::new_v4(),card,generation,revision,sha,format)
    }

    pub(crate) fn plan_with_id(self,id:Uuid,card:&str,generation:u64,revision:u64,sha:&str,format:Format)->R<Pending>{
        if id.is_nil() || !characters::valid_id(card) || revision == 0 || !digest(sha) {
            return Err("Open the exact approved Character version before tracking its export.".into());
        }
        let start = Start {
            format_version:1, id, project_id:self.project.clone(),
            character_id:card.into(), character_generation:generation, revision,
            approved_glb_sha256:sha.into(), format, started_at_unix_ms:0,
        };
        Ok(Pending { journal:self, start, folder:None })
    }

    fn read_exact(&self, parent: &Path, id: Uuid) -> R<Option<(Start, Option<End>)>> {
        let Some(folder)=child_dir(parent,&id.to_string(),false)? else {return Ok(None)};
        let Some(start)=read_event::<Start>(&folder,"spawn.json")? else {return Ok(None)};
        if start.format_version!=1 || start.id!=id || start.project_id!=self.project
            || !characters::valid_id(&start.character_id) || start.revision==0
            || start.started_at_unix_ms==0 || !digest(&start.approved_glb_sha256)
        { return Err(STORE_ERROR.into()); }
        let end=read_event::<End>(&folder,"end.json")?;
        if end.as_ref().is_some_and(|e|
            e.format_version!=1 || e.id!=id || e.completed_at_unix_ms==0 ||
            matches!(&e.state, Outcome::Finished{manifest_sha256} if !digest(manifest_sha256)))
        { return Err(STORE_ERROR.into()); }
        Ok(Some((start,end)))
    }

    fn all_ids(parent: &Path) -> R<Vec<Uuid>> {
        let mut ids=Vec::new();
        for (n,entry) in fs::read_dir(parent).map_err(|_| STORE_ERROR)?.enumerate() {
            if n >= MAX_JOBS + 1 { return Err("The native Blender job history reached its local limit.".into()); }
            let name=entry.map_err(|_| STORE_ERROR)?.file_name();
            if let Some(value)=name.to_str().and_then(|s|Uuid::parse_str(s).ok())
                && value.to_string()==name.to_string_lossy()
            { ids.push(value); }
        }
        Ok(ids)
    }

    pub(crate) fn list(&self, card: Option<&str>, limit: usize, offset: usize) -> R<Value> {
        if !(1..=100).contains(&limit) || offset > MAX_JOBS ||
            card.is_some_and(|s|!characters::valid_id(s))
        { return Err("Choose a valid Character and a bounded Blender job page.".into()); }
        let mut rows=Vec::new();
        if let Some(parent)=self.shelf(false)? {
            for id in Self::all_ids(&parent)? {
                if let Some((start,end))=self.read_exact(&parent,id)?
                    && card.is_none_or(|requested|requested==start.character_id)
                { rows.push((start,end)); }
            }
        }
        rows.sort_unstable_by(|a,b|
            (b.0.started_at_unix_ms,b.0.id).cmp(&(a.0.started_at_unix_ms,a.0.id)));
        let total=rows.len();
        let entries=rows.into_iter().skip(offset).take(limit).map(|(start,end)|{
            let phase=match &end {
                Some(End{state:Outcome::Finished{..},..}) => "finished",
                Some(End{state:Outcome::Failed,..}) => "failed",
                Some(End{state:Outcome::Cancelled,..}) => "cancelled",
                None => "started-outcome-unknown",
            };
            json!({"job":start,"status":phase,"result":end,"liveStateVerified":false})
        }).collect::<Vec<_>>();
        Ok(json!({"jobs":entries,"total":total,"offset":offset}))
    }

    pub(crate) fn events(&self, id: Uuid) -> R<Value> {
        let parent=self.shelf(false)?.ok_or("No native Blender job with that ID in this project.")?;
        let (start,end)=self.read_exact(&parent,id)?
            .ok_or("No native Blender job with that ID in this project.")?;
        let mut events=vec![json!({"event":"process-started","metadata":start})];
        if let Some(end)=end {
            events.push(json!({"event":"export-outcome","metadata":end}));
        }
        Ok(json!({"jobId":id,"events":events,"liveStateVerified":false}))
    }
}

impl Pending {
    pub(crate) fn spawned(&mut self) -> R<()> {
        if self.folder.is_some(){return Err(STORE_ERROR.into());}
        let parent=self.journal.shelf(true)?.ok_or(STORE_ERROR)?;
        let _lease=projects::lease(&parent,"ledger.lock").map_err(|_| STORE_ERROR)?;
        if Journal::all_ids(&parent)?.len() >= MAX_JOBS {return Err("The native Blender job history reached its local limit.".into());}
        let folder=child_dir(&parent,&self.start.id.to_string(),true)?.ok_or(STORE_ERROR)?;
        self.start.started_at_unix_ms=now_ms();
        if self.start.started_at_unix_ms==0 {return Err(STORE_ERROR.into());}
        write_event(&folder,"spawn.json",&self.start)?;
        projects::sync_dir(&parent);
        self.folder=Some(folder);
        Ok(())
    }

    /// No spawned child, no receipt. A result-write error is not a claim
    /// that an already-published export failed or could be safely repeated.
    pub(crate) fn finalize(self, result: &R<PathBuf>) -> R<()> {
        self.finalize_reaped(result,false)
    }

    pub(crate) fn finalize_reaped(self, result: &R<PathBuf>, cancelled:bool) -> R<()> {
        let Some(folder)=self.folder else {return Ok(());};
        let state=match result {
            Ok(bundle)=>{
                let (file,len)=projects::checked_file(bundle,Path::new("manifest.json")).map_err(|_| STORE_ERROR)?;
                if len==0 || len>MAX_MANIFEST_BYTES {return Err(STORE_ERROR.into());}
                let mut raw=Vec::with_capacity(len as usize);
                file.take(MAX_MANIFEST_BYTES+1).read_to_end(&mut raw).map_err(|_| STORE_ERROR)?;
                if raw.len() as u64 != len {return Err(STORE_ERROR.into());}
                let manifest:Value=serde_json::from_slice(&raw).map_err(|_| STORE_ERROR)?;
                if manifest["approvedGlbSha256"]!=self.start.approved_glb_sha256 || manifest["model"]!=self.start.format.model() {
                    return Err(STORE_ERROR.into());
                }
                Outcome::Finished{manifest_sha256:format!("{:x}",Sha256::digest(raw))}
            },
            Err(_) if cancelled=>Outcome::Cancelled,
            Err(_)=>Outcome::Failed,
        };
        let completed_at_unix_ms=now_ms();
        if completed_at_unix_ms==0 {return Err(STORE_ERROR.into());}
        write_event(&folder,"end.json",&End{format_version:1,id:self.start.id,completed_at_unix_ms,state})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blender_receipts_never_treat_pending_intents_as_process_starts() {
        let temp=tempfile::tempdir().unwrap();
        let lib=projects::Library::at(temp.path().join("library"));
        let project=lib.create("Blender jobs current").unwrap();
        let foreign=lib.create("Blender jobs foreign").unwrap();
        let data=temp.path().join("app-data");
        let journal=||Journal::at(&project.root,&project.info.id,data.clone()).unwrap();
        let mut job=journal().plan("character-AbC123",1,16,&"a".repeat(64),Format::Obj).unwrap();
        let id=job.start.id;
        assert_eq!(journal().list(None,10,0).unwrap()["total"],0);
        assert!(!data.exists());
        assert!(journal().events(id).is_err());
        let stayed_unstarted=journal().plan("character-AbC123",1,16,&"a".repeat(64),Format::Fbx).unwrap();
        stayed_unstarted.finalize(&Err("No valid user destination.".into())).unwrap();
        assert!(!data.exists());
        job.spawned().unwrap();
        assert!(job.spawned().is_err());
        assert_eq!(journal().list(None,10,0).unwrap()["jobs"][0]["status"],"started-outcome-unknown");
        assert_eq!(journal().events(id).unwrap()["liveStateVerified"],false);
        let other=Journal::at(&foreign.root,&foreign.info.id,data.clone()).unwrap();
        assert!(other.events(id).is_err());
        assert_eq!(other.list(None,10,0).unwrap()["total"],0);
        job.finalize(&Err("An internal Blender path must not be exposed.".into())).unwrap();
        let events=journal().events(id).unwrap();
        assert_eq!(events["events"][1]["metadata"]["state"]["status"],"failed");
        assert!(!events.to_string().contains("must not be exposed"));
        assert_eq!(journal().list(Some("character-Other1"),10,0).unwrap()["total"],0);
        assert_eq!(journal().list(None,10,1).unwrap()["jobs"].as_array().unwrap().len(),0);
        assert!(journal().list(None,0,0).is_err());
        assert!(journal().list(None,10,2049).is_err());
    }

    #[test]
    #[ignore="requires Blender 5.3 and an exact approved Stage16 portable fixture"]
    fn actual_approved_fbx_and_obj_children_write_only_scoped_job_results() {
        let backup=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_APPROVED_BACKUP").unwrap());
        let temp=tempfile::tempdir().unwrap();
        let lib=projects::Library::at(temp.path().join("library"));
        let project=lib.restore(&backup).unwrap();
        let catalog=characters::Catalog::open(&project.root).unwrap();
        let card=catalog.selected().or_else(||catalog.entries.first()).unwrap();
        let folder=card.path(&project.root);
        let route=super::super::Route::open(&folder).unwrap();
        let sha=route.final_candidate().unwrap().glb.sha256.clone();
        let journal=||Journal::at(&project.root,&project.info.id,temp.path().join("app-data")).unwrap();
        assert_eq!(journal().list(None,10,0).unwrap()["total"],0);
        for (index,format) in [Format::Fbx,Format::Obj].into_iter().enumerate() {
            let target=temp.path().join(index.to_string());
            fs::create_dir(&target).unwrap();
            let mut job=journal().plan(&card.id,card.generation(),route.revision,&sha,format).unwrap();
            let id=job.start.id;
            let mut observe=||{
                job.spawned()?;
                assert_eq!(journal().events(id).unwrap()["events"].as_array().unwrap().len(),1);
                assert_eq!(journal().list(None,10,0).unwrap()["total"],index+1);
                assert!(fs::read_dir(&target).unwrap().next().is_none());
                Ok(())
            };
            let output=match format {
                Format::Fbx=>route.export_final_fbx_observed(&folder,&target,Some(&mut observe)),
                Format::Obj=>route.export_final_obj_observed(&folder,&target,Some(&mut observe)),
            };
            job.finalize(&output).unwrap();
            let manifest=fs::read(output.unwrap().join("manifest.json")).unwrap();
            let actual_hash=format!("{:x}",Sha256::digest(manifest));
            let events=journal().events(id).unwrap();
            assert_eq!(events["events"][0]["metadata"]["approvedGlbSha256"],sha);
            assert_eq!(events["events"][1]["metadata"]["state"]["manifestSha256"],actual_hash);
            assert!(!events.to_string().contains(target.to_str().unwrap()));
            assert_eq!(events["liveStateVerified"],false);
        }
        let reopened=journal().list(Some(&card.id),10,0).unwrap();
        assert_eq!(reopened["total"],2);
        assert!(reopened["jobs"].as_array().unwrap().iter().all(|row|row["status"]=="finished"));
        assert_eq!(super::super::Route::open(&folder).unwrap().revision,route.revision);
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use crate::production::blender_job_control::{CancelRequest,ExportControl,CANCEL_ERROR};

    #[test]
    #[ignore="requires Blender 5.3 and approved Stage16 portable fixture"]
    fn cancelling_actual_blender_children_leaves_no_published_package() {
        let backup=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE15_APPROVED_BACKUP").unwrap());
        let temp=tempfile::tempdir().unwrap();
        let lib=projects::Library::at(temp.path().join("library"));
        let project=lib.restore(&backup).unwrap();
        let roster=characters::Catalog::open(&project.root).unwrap();
        let card=roster.selected().or_else(||roster.entries.first()).unwrap();
        let folder=card.path(&project.root);
        let route=super::super::Route::open(&folder).unwrap();
        let sha=route.final_candidate().unwrap().glb.sha256.clone();
        let journal=||Journal::at(&project.root,&project.info.id,temp.path().join("app-data")).unwrap();
        let another=ExportControl::default();
        another.start().unwrap();
        for (index,format) in [Format::Obj,Format::Fbx].into_iter().enumerate(){
            let destination=temp.path().join(format!("cancel-at-launch-{index}"));
            fs::create_dir(&destination).unwrap();
            let control=ExportControl::default();
            control.start().unwrap();
            let mut job=journal().plan(&card.id,card.generation(),route.revision,&sha,format).unwrap();
            let id=job.start.id;
            let mut observed=||{
                job.spawned()?;
                assert_eq!(control.request_cancel(),CancelRequest::Requested);
                assert_eq!(journal().events(id).unwrap()["events"].as_array().unwrap().len(),1);
                Ok(())
            };
            let result=match format{
                Format::Obj=>route.export_final_obj_controlled(&folder,&destination,Some(&mut observed),Some(&control)),
                Format::Fbx=>route.export_final_fbx_controlled(&folder,&destination,Some(&mut observed),Some(&control)),
            };
            assert_eq!(result.as_ref().unwrap_err(),CANCEL_ERROR);
            assert!(control.finish());
            job.finalize_reaped(&result,true).unwrap();
            assert!(fs::read_dir(&destination).unwrap().next().is_none());
            let events=journal().events(id).unwrap();
            assert_eq!(events["events"][1]["metadata"]["state"]["status"],"cancelled");
            assert!(another.check().is_ok());
        }
        let remaining=super::super::Route::open(&folder).unwrap();
        assert_eq!(remaining.revision,route.revision);
        assert_eq!(remaining.final_candidate().unwrap().glb.sha256,sha);
        assert!(another.begin_publish().is_ok());
    }
}
