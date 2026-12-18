//! Native managed directory for the exact current mesh/segmentation handoff.
//! Preparing these bytes is not permission to advance the production stage.
use super::{Artifact, Route, STEPS, R, digest, err, early_handoff_slots, groups::*, owned_dir, sync_dir, valid_digest};
use super::{rig::RigMcpScope, staged_return::Scope};
use crate::projects;
use serde::Deserialize;
use serde_json::{Value,json};
use super::view_pairing::{recheck_view_sources,verified_view_sources};
use std::{fs,io::{self,Write},path::Path};

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct Request {
    project_id:String,
    id:String,
    expected_revision:u64,
    expected_receipt_sha256:String,
}

struct Member<'a>{slot:String, filename:String, artifact:&'a Artifact}
struct Spec<'a>{files:Vec<Member<'a>>, manifest:Vec<u8>, sha256:String}

impl<'a> Spec<'a>{
    fn new(route:&'a Route,references:&[String])->R<Self>{
        let slots=early_handoff_slots(route.completed).ok_or("Open the exact active mesh or segmentation handoff.")?;
        let mut files=Vec::with_capacity(slots.len());
        for slot in slots{
            let artifact=route.get(slot).ok_or("A required handoff input is missing.")?;
            let role=slot.key();
            let filename=format!("{role}.{}",artifact.extension);
            files.push(Member{slot:role,filename,artifact});
        }
        let bound=files.iter().map(|m|json!({"slot":m.slot,"path":m.filename,
            "sha256":m.artifact.sha256,"bytes":m.artifact.bytes})).collect::<Vec<_>>();
        let manifest=serde_json::to_vec_pretty(&json!({"format":1,"step":STEPS[route.completed].0,
            "orderedSourceSha256s":references,"files":bound})).map_err(err)?;
        let sha256=digest(&manifest);
        Ok(Self{files,manifest,sha256})
    }

    fn verify(&self,root:&Path,dir:&Path)->R<()>{
        let relative=dir.strip_prefix(root).map_err(err)?;
        if projects::directory(dir)?!=dir || fs::read_dir(dir).map_err(err)?.count()!=self.files.len()+1 {
            return Err("The managed early handoff is not its exact verified directory.".into());
        }
        let check=|name:&str,bytes:u64,sha:&str|->R<()>{
            let (file,size)=projects::checked_file(root,&relative.join(name))?;
            if size!=bytes || projects::stream(file,io::sink(),bytes)?.1!=sha{
                return Err("A managed early handoff file does not match its saved bytes.".into());
            }
            Ok(())
        };
        for m in &self.files{ check(&m.filename,m.artifact.bytes,&m.artifact.sha256)?; }
        check("handoff.json",self.manifest.len() as u64,&self.sha256)
    }

    fn response_files(&self)->Vec<Value>{
        self.files.iter().map(|m|json!({"slot":m.slot,"name":m.filename,
            "sha256":m.artifact.sha256,"bytes":m.artifact.bytes})).collect()
    }
}

pub(super) fn prepare_arguments(project:&str, id:&str, route:&Route,references:&[String])->R<Value>{
    let spec=Spec::new(route,references)?;
    Ok(json!({"mode":"early","projectId":project,"id":id,
        "expectedRevision":route.revision,"expectedReceiptSha256":spec.sha256}))
}

pub(crate) fn export_current(root:&Path,session:&str,req:Request)->R<Value>{
    if req.project_id!=session{return Err("The requested project does not match this session.".into());}
    if !valid_digest(&req.expected_receipt_sha256){return Err("Use the exact prepared early handoff receipt SHA-256.".into());}
    let bound=RigMcpScope::new(root,session,&req.id,req.expected_revision)?;
    let (references,route)=bound.load()?;
    let spec=Spec::new(&route,&references)?;
    if spec.sha256!=req.expected_receipt_sha256 {
        return Err("The prepared early handoff receipt no longer matches the active route.".into());
    }
    let local=Scope::new(root,session,&req.project_id,&req.id,req.expected_revision,&references)?;
    let guards=local.lock_for_commit(&route)?;
    let mut stamps=Vec::with_capacity(spec.files.len());
    for m in &spec.files {stamps.push((m.artifact,bound.verify(m.artifact,io::sink(),&m.slot)?));}
    let depth=if route.completed==3 {route.verified_depth_views(&local.folder)?}else{Vec::new()};
    let source=if route.completed==3{Some(verified_view_sources(&local,&req.id,&references)?)}else{None};
    let recheck=||->R<()>{
        bound.recheck(&references,&route,&stamps)?;
        if let Some(source)=&source{recheck_view_sources(&local,source)?;}
        for stamp in &depth{
            stamp.recheck(&local.folder).map_err(|_|"A Color or Depth input changed while exporting the package.")?;
        }
        Ok(())
    };
    let parent=local.folder.join("early-handoffs");
    let directory=parent.join(&spec.sha256);
    let relative=directory.strip_prefix(root).map_err(err)?;
    let existed=projects::checked(root,relative)?.is_some();
    if existed{
        spec.verify(root,&directory).map_err(|_|"The existing early handoff directory is not exact; no file was overwritten.")?;
        recheck()?;
    }else{
        owned_dir(&parent,true)?;
        let work=tempfile::Builder::new().prefix(".early-handoff-").tempdir_in(&parent).map_err(err)?;
        for m in &spec.files{
            copy_checked(&m.artifact.path(&local.folder),&work.path().join(&m.filename),m.artifact)?;
        }
        let mut file=fs::OpenOptions::new().write(true).create_new(true).open(work.path().join("handoff.json")).map_err(err)?;
        file.write_all(&spec.manifest).and_then(|_|file.sync_all()).map_err(err)?;
        drop(file);
        spec.verify(root,work.path())?;
        sync_dir(work.path());
        recheck()?;
        owned_dir(&parent,false)?;
        super::publish_reference_folder(work.path(),&directory).map_err(err)?;
        sync_dir(&parent);
        spec.verify(root,&directory)?;
    }
    drop(guards);
    let path=relative.to_str().ok_or("Invalid managed handoff path.")?.replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"projectId":session,"characterId":req.id,"revision":route.revision,"scope":"activeEarlyHandoff",
        "receiptSha256":spec.sha256,"packageDirectory":path,"files":spec.response_files(),
        "status":if existed{"already-intact"}else{"materialized-exact"},
        "stageAdvanced":false,"newReceiptRegistered":false,"startsBlender":false}))
}

const DEPTH_ENTRY_MAX:u64=24*1024*1024;
const DEPTH_ZIP_MAX:u64=96*1024*1024;
const FACES:[super::Face;4]=[super::Face::Front,super::Face::Back,super::Face::Left,super::Face::Right];

fn zip_depth_views(
    scope:&RigMcpScope<'_>, route:&Route, part:super::Part,
)->R<Vec<u8>>{
    use async_zip::{base::{read::mem::ZipFileReader,write::ZipFileWriter},Compression,ZipEntryBuilder};
    use futures_lite::{future::block_on,io::AsyncReadExt};
    let files=FACES.into_iter().map(|face|{
        let a=route.get(super::Slot::View(part,face,true)).ok_or("A current depth map is missing.")?;
        if a.extension!="png" || a.bytes==0 || a.bytes>DEPTH_ENTRY_MAX {
            return Err("Depth ZIP needs each verified PNG within the 24 MiB per-file limit.".into());
        }
        Ok((format!("{}.png",face.key()),a))
    }).collect::<R<Vec<_>>>()?;
    let total=files.iter().map(|(_,a)|a.bytes).sum::<u64>();
    if total>DEPTH_ZIP_MAX {return Err("An exact Depth archive exceeds the supported byte budget.".into());}
    let mut writer=ZipFileWriter::new(Vec::with_capacity(total as usize+1024));
    for (f,a) in &files {
        let mut contents=Vec::with_capacity(a.bytes as usize);
        scope.verify(a,&mut contents,f)?;
        block_on(writer.write_entry_whole(ZipEntryBuilder::new(f.as_str().into(),Compression::Stored),&contents))
            .map_err(|_|"Could not write an exact Depth archive member.")?;
    }
    let zip=block_on(writer.close()).map_err(|_|"Could not finish the exact Depth archive.")?;
    let reader=block_on(ZipFileReader::new(zip.as_slice().to_vec())).map_err(|_|"Could not reopen the Depth archive.")?;
    if reader.file().zip64()||reader.file().entries().len()!=files.len() {
        return Err("The archive must contain exactly four verified Depth PNGs.".into());
    }
    for (i,((name,a),entry)) in files.iter().zip(reader.file().entries()).enumerate(){
        if entry.filename().as_bytes()!=name.as_bytes() || entry.uncompressed_size()!=a.bytes
            || entry.compressed_size()!=a.bytes || entry.compression()!=Compression::Stored {
            return Err("The reopened Depth archive does not have the expected names and sizes.".into());
        }
        let (crc,hash)=block_on(async {
            let mut member=reader.reader_with_entry(i).await.map_err(|_|"Cannot open the verified member.")?;
            let expected=member.entry().crc32();
            let mut bytes=Vec::with_capacity(a.bytes as usize);
            (&mut member).take(a.bytes+1).read_to_end(&mut bytes).await.map_err(|_|"Cannot verify the member contents.")?;
            Ok::<_,String>((bytes.len() as u64==a.bytes&&member.compute_hash()==expected,digest(&bytes)))
        })?;
        if !crc||hash!=a.sha256 {return Err("The reopened Depth archive does not preserve an exact PNG.".into());}
    }
    Ok(zip)
}

/// The original depth-upload handoff consists of two separate four-view
/// archives. Color references verify lineage; they are never included in the ZIPs.
pub(crate) fn prepare_depth_archives(root:&Path,session:&str,req:Request)->R<Value>{
    if req.project_id!=session || !valid_digest(&req.expected_receipt_sha256) {
        return Err("Use this project and its exact prepared early handoff receipt.".into());
    }
    let bound=RigMcpScope::new(root,session,&req.id,req.expected_revision)?;
    let (refs,route)=bound.load()?;
    if route.completed!=3 {return Err("Depth ZIPs are available only at the current Generate mesh handoff.".into());}
    let spec=Spec::new(&route,&refs)?;
    if spec.sha256!=req.expected_receipt_sha256 {return Err("The active Depth handoff receipt changed.".into());}
    let local=Scope::new(root,session,&req.project_id,&req.id,req.expected_revision,&refs)?;
    let stamps=spec.files.iter().map(|m|Ok((m.artifact,bound.verify(m.artifact,io::sink(),&m.slot)?)))
        .collect::<R<Vec<_>>>()?;
    let depths=route.verified_depth_views(&local.folder)?;
    let sources=verified_view_sources(&local,&req.id,&refs)?;
    let read_again=||->R<()>{
        bound.recheck(&refs,&route,&stamps)?;
        recheck_view_sources(&local,&sources)?;
        for d in &depths {d.recheck(&local.folder).map_err(|_|"A paired Color or Depth map changed.")?;}
        Ok(())
    };
    read_again()?;
    let files=[("head-depth.zip",zip_depth_views(&bound,&route,super::Part::Head)?),
        ("body-depth.zip",zip_depth_views(&bound,&route,super::Part::Body)?)];
    let describe=|name:&str,bytes:&[u8]|json!({"name":name,"bytes":bytes.len(),"sha256":digest(bytes)});
    let archive_rows=files.iter().map(|(name,bytes)|describe(name,bytes)).collect::<Vec<_>>();
    let receipt=serde_json::to_vec_pretty(&json!({"format":1,"kind":"character-depth-zip-pair","verifiedDepthReceiptSha256":spec.sha256,
        "archives":archive_rows,"colorImagesIncluded":false})).map_err(err)?;
    let id=digest(&receipt);
    let parent=local.folder.join("depth-archives");
    let directory=parent.join(&id);
    let relative=directory.strip_prefix(root).map_err(err)?;
    let verify=|folder:&Path|->R<()>{
        let rel=folder.strip_prefix(root).map_err(err)?;
        if projects::directory(folder)?!=folder || fs::read_dir(folder).map_err(err)?.count()!=3 {
            return Err("The existing Depth archive folder is not exact; no files were overwritten.".into());
        }
        for (name,data) in files.iter().map(|(n,b)|(*n,b.as_slice())).chain([("handoff.json",receipt.as_slice())]){
            let file=projects::open_regular_member(root,&rel.join(name))?;
            let (len,sha)=projects::stream(file,io::sink(),data.len() as u64)?;
            if len!=data.len() as u64 || sha!=digest(data) {
                return Err("An existing Depth archive differs from the verified bytes; no files were overwritten.".into());
            }
        }
        Ok(())
    };
    let _guards=local.lock_for_commit(&route)?;
    read_again()?;
    let existed=projects::checked(root,relative)?.is_some();
    if !existed{
        owned_dir(&parent,true)?;
        let temp=tempfile::Builder::new().prefix(".depth-archives-").tempdir_in(&parent).map_err(err)?;
        for (name,data) in files.iter().map(|(n,b)|(*n,b.as_slice())).chain([("handoff.json",receipt.as_slice())]){
            fs::OpenOptions::new().create_new(true).write(true).open(temp.path().join(name))
                .and_then(|mut f|{f.write_all(data)?;f.sync_all()}).map_err(err)?;
        }
        verify(temp.path())?;
        read_again()?;
        owned_dir(&parent,false)?;
        super::publish_reference_folder(temp.path(),&directory).map_err(err)?;
        sync_dir(&parent);
    }
    verify(&directory)?;
    let path=relative.to_str().ok_or("Invalid managed Depth archive path.")?.replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"projectId":session,"characterId":req.id,"workflowRevision":route.revision,
        "receiptSha256":id,"pairedDepthReceiptSha256":spec.sha256,"packageDirectory":path,"archives":archive_rows,
        "status":if existed{"already-intact"}else{"materialized-exact"},"stageAdvanced":false,
        "startsBlender":false,"uploaded":false}))
}

// async_zip needs asynchronous I/O traits. This adapter is only used by the
// synchronous local package worker on ordinary private files.
struct LocalArchiveFile(fs::File);
impl futures_lite::io::AsyncRead for LocalArchiveFile{
    fn poll_read(mut self:std::pin::Pin<&mut Self>,_:&mut std::task::Context<'_>,b:&mut [u8])
        ->std::task::Poll<io::Result<usize>>{std::task::Poll::Ready(io::Read::read(&mut self.0,b))}
}
impl futures_lite::io::AsyncWrite for LocalArchiveFile{
    fn poll_write(mut self:std::pin::Pin<&mut Self>,_:&mut std::task::Context<'_>,b:&[u8])
        ->std::task::Poll<io::Result<usize>>{std::task::Poll::Ready(self.0.write(b))}
    fn poll_flush(mut self:std::pin::Pin<&mut Self>,_:&mut std::task::Context<'_>)
        ->std::task::Poll<io::Result<()>>{std::task::Poll::Ready(self.0.flush())}
    fn poll_close(mut self:std::pin::Pin<&mut Self>,_:&mut std::task::Context<'_>)
        ->std::task::Poll<io::Result<()>>{std::task::Poll::Ready(self.0.flush())}
}
impl futures_lite::io::AsyncSeek for LocalArchiveFile{
    fn poll_seek(mut self:std::pin::Pin<&mut Self>,_:&mut std::task::Context<'_>,pos:io::SeekFrom)
        ->std::task::Poll<io::Result<u64>>{std::task::Poll::Ready(io::Seek::seek(&mut self.0,pos))}
}

pub(super) fn write_exact_archive(
    root:&Path,scope:&RigMcpScope<'_>,work:&Path,leaf:&str,models:&[(String,&Artifact)],
)->R<(u64,String)>{
    use async_zip::{base::{read::seek::ZipFileReader,write::ZipFileWriter},Compression,ZipEntryBuilder};
    use futures_lite::{future::block_on,io::{AsyncReadExt,BufReader}};
    use sha2::{Digest,Sha256};
    let safe_name = |name: &str| {
        !name.is_empty() && name.len() <= 128 && !name.starts_with('.')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    let mut names = std::collections::BTreeSet::new();
    if !safe_name(leaf) || !leaf.ends_with(".zip") || !(1..=4).contains(&models.len())
        || models.iter().any(|(name, a)| !safe_name(name) || !names.insert(name)
            || a.bytes == 0 || a.bytes > 384 * 1024 * 1024)
    {
        return Err("An exact archive member is outside the supported file name, uniqueness or size contract.".into());
    }
    let work_rel=work.strip_prefix(root).map_err(err)?;
    let file=fs::OpenOptions::new().create_new(true).write(true).open(work.join(leaf)).map_err(err)?;
    let mut writer=ZipFileWriter::new(LocalArchiveFile(file)).force_no_zip64();
    for (name,a) in models {
        let mut bytes=Vec::with_capacity(a.bytes as usize);
        scope.verify(a,&mut bytes,name)?;
        if name.ends_with(".glb") && bytes.get(..4)!=Some(b"glTF"){return Err("The accepted native GLB header is invalid.".into());}
        block_on(writer.write_entry_whole(ZipEntryBuilder::new(name.as_str().into(),Compression::Stored),&bytes))
            .map_err(|_|"Could not write the exact handoff archive member.")?;
    }
    block_on(writer.close()).map_err(|_|"Could not finish the exact handoff archive.")?.0.sync_all().map_err(err)?;
    let reopen=projects::open_regular_member(root,&work_rel.join(leaf))?;
    let bytes=reopen.metadata().map_err(err)?.len();
    let mut zip=block_on(ZipFileReader::new(BufReader::new(LocalArchiveFile(reopen)))).map_err(|_|"Cannot reopen the handoff ZIP.")?;
    if zip.file().zip64()||zip.file().entries().len()!=models.len(){return Err("The reopened archive does not contain exactly the selected handoff members.".into());}
    for (index,(name,a)) in models.iter().enumerate(){
        let entry=&zip.file().entries()[index];
        if entry.filename().as_bytes()!=name.as_bytes() || entry.uncompressed_size()!=a.bytes
            || entry.compressed_size()!=a.bytes || entry.compression()!=Compression::Stored {
            return Err("The reopened handoff archive has the wrong file names or sizes.".into());
        }
        let (size,hash,crc)=block_on(async{
            let mut rd=zip.reader_with_entry(index).await.map_err(|_|"Cannot open the verified archive member.")?;
            let expected=rd.entry().crc32();
            let mut sha=Sha256::new();
            let mut total=0u64;
            let mut buf=vec![0u8;128*1024];
            loop{
                let n=rd.read(&mut buf).await.map_err(|_|"Cannot read the verified archive member.")?;
                if n==0{break;}
                total+=n as u64;
                if total>a.bytes{return Err("A reopened handoff ZIP member exceeded its size.");}
                sha.update(&buf[..n]);
            }
            Ok::<_,&str>((total,format!("{:x}",sha.finalize()),rd.compute_hash()==expected))
        })?;
        if size!=a.bytes||!crc||hash!=a.sha256{return Err("The reopened handoff ZIP did not preserve the exact approved original.".into());}
    }
    drop(zip);
    let (_,sha)=projects::stream(projects::open_regular_member(root,&work_rel.join(leaf))?,io::sink(),bytes)?;
    Ok((bytes,sha))
}

pub(crate) fn prepare_segmentation_archive(root:&Path,session:&str,req:Request)->R<Value>{
    const LEAF:&str="segmentation.zip";
    const MODEL_MAX:u64=384*1024*1024;
    if req.project_id!=session || !valid_digest(&req.expected_receipt_sha256) {
        return Err("Use this project and its exact prepared segmentation handoff receipt.".into());
    }
    let scope=RigMcpScope::new(root,session,&req.id,req.expected_revision)?;
    let (refs,route)=scope.load()?;
    if route.completed!=5{return Err("The segmentation ZIP requires the active Segment mesh handoff.".into());}
    let spec=Spec::new(&route,&refs)?;
    if spec.sha256!=req.expected_receipt_sha256{return Err("The active segmentation handoff receipt changed.".into());}
    let models=[super::Part::Head,super::Part::Body].into_iter().map(|part|{
        let a=route.get(super::Slot::Mesh(part,false)).ok_or("Missing accepted group mesh.")?;
        if a.extension!="glb" || !(1..=MODEL_MAX).contains(&a.bytes) {
            return Err("The exact accepted mesh must be a bounded native GLB.".into());
        }
        Ok((format!("{}.glb",part.key()),a))
    }).collect::<R<Vec<_>>>()?;
    let stamps=models.iter().map(|(name,a)|Ok((*a,scope.verify(a,io::sink(),name)?))).collect::<R<Vec<_>>>()?;
    let local=Scope::new(root,session,&req.project_id,&req.id,req.expected_revision,&refs)?;
    let _guards=local.lock_for_commit(&route)?;
    scope.recheck(&refs,&route,&stamps)?;
    let parent=local.folder.join("segmentation-archives");
    owned_dir(&parent,true)?;
    let work=tempfile::Builder::new().prefix(".segmentation-archive-").tempdir_in(&parent).map_err(err)?;
    let parent_stamp=fs::symlink_metadata(&parent).map_err(err)?;
    let (bytes,sha)=write_exact_archive(root,&scope,work.path(),LEAF,&models)?;
    let files=models.iter().map(|(name,a)|json!({"name":name,"bytes":a.bytes,"sha256":a.sha256})).collect::<Vec<_>>();
    let manifest=serde_json::to_vec_pretty(&json!({"format":1,"kind":"character-segmentation-zip",
        "sourceReceiptSha256":spec.sha256,"archive":{"name":LEAF,"bytes":bytes,"sha256":sha},"members":files})).map_err(err)?;
    let receipt=digest(&manifest);
    let directory=parent.join(&receipt);
    let relative=directory.strip_prefix(root).map_err(err)?;
    let verify=|folder:&Path|->R<()>{
        let rel=folder.strip_prefix(root).map_err(err)?;
        if projects::directory(folder)?!=folder || fs::read_dir(folder).map_err(err)?.count()!=2 {
            return Err("The existing segmentation archive folder is not exact; no files were overwritten.".into());
        }
        for (name,count,expected) in [(LEAF,bytes,sha.as_str()),("handoff.json",manifest.len() as u64,receipt.as_str())]{
            let (len,hash)=projects::stream(projects::open_regular_member(root,&rel.join(name))?,io::sink(),count)?;
            if len!=count||hash!=expected{return Err("The existing segmentation archive changed; no files were overwritten.".into());}
        }
        Ok(())
    };
    let existed=projects::checked(root,relative)?.is_some();
    if !existed{
        fs::OpenOptions::new().create_new(true).write(true).open(work.path().join("handoff.json"))
            .and_then(|mut f|{f.write_all(&manifest)?;f.sync_all()}).map_err(err)?;
        verify(work.path())?;
        scope.recheck(&refs,&route,&stamps)?;
        owned_dir(&parent,false)?;
        super::manual_view_prompts::publish_reference_folder_checked(work.path(),&directory,&parent_stamp).map_err(err)?;
        sync_dir(&parent);
    }
    verify(&directory)?;
    scope.recheck(&refs,&route,&stamps)?;
    let path=relative.to_str().ok_or("Invalid managed segmentation archive path.")?.replace(std::path::MAIN_SEPARATOR,"/");
    Ok(json!({"projectId":session,"characterId":req.id,"workflowRevision":route.revision,
        "receiptSha256":receipt,"sourceReceiptSha256":spec.sha256,"packageDirectory":path,
        "archive":{"name":LEAF,"bytes":bytes,"sha256":sha,"members":files},
        "status":if existed{"already-intact"}else{"materialized-exact"},"stageAdvanced":false,
        "startsBlender":false,"uploaded":false}))
}
