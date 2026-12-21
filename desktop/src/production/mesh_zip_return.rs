//! Inspect and read only explicitly named members; never extract to a path.
use super::mesh_fbx::prepare_zip_mesh_fbx;
use super::mesh_pair_return::{INBOX, MESH_PAIR_BYTES, check_empty_for, receipt_for};
use super::staged_return::{Scope, plain_basename};
use super::{Artifact, Part, R, Route, Slot, digest, valid_digest};
use crate::{glb, projects, viewer_inspect::same_object};
use async_zip::{Compression, base::read::mem::ZipFileReader};
use futures_lite::{future::block_on, io::AsyncReadExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_ARCHIVE: u64 = 192 * 1024 * 1024;
const MAX_MEMBERS: usize = 128;
const MAX_DECLARED_TOTAL: u64 = 384 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    archive: Archive,
    head: Option<Selection>,
    body: Option<Selection>,
    entry_names: Option<[String; 2]>,
    expected_stage: Option<String>,
    idempotency_key: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Archive {
    file_name: String,
    expected_sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    entry_name: String,
    expected_sha256: String,
}

struct CheckedArchive {
    reader: ZipFileReader,
    path: PathBuf,
    stamp: Metadata,
}

struct Member {
    name: String,
    offset: u64,
    size: u64,
    compressed: u64,
    crc: u32,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
}
fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn safe_entry(name: &str, is_dir: bool) -> bool {
    let trimmed = if is_dir {
        name.strip_suffix('/').unwrap_or(name)
    } else {
        name
    };
    !trimmed.is_empty()
        && trimmed.len() <= 240
        && trimmed.split('/').count() <= 8
        && trimmed.split('/').all(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_ascii_uppercase();
            let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.len() == 4
                    && matches!(stem.as_bytes()[3], b'1'..=b'9'));
            !device
                && !part.is_empty()
                && part.len() <= 160
                && !part.ends_with([' ', '.'])
                && part.trim() == part
                && part.bytes().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, b' ' | b'.' | b'-' | b'_' | b'(' | b')')
                })
        })
}

fn guarded_directory(bytes: &[u8]) -> R<Vec<Member>> {
    // Limit the directory before passing bytes to a library that allocates
    // using the advertised count. This deliberately accepts conventional
    // single-disk ZIP (no file comment/ZIP64) only. All inflation/CRC uses
    // the established reader; the checks here enforce scope and header agreement.
    let malformed = "ZIP directory or member metadata is invalid or unsupported.";
    let eocd = bytes.len().checked_sub(22).ok_or(malformed)?;
    let end = &bytes[eocd..];
    if &end[..4] != b"PK\x05\x06"
        || end[4..].windows(4).any(|w| w == b"PK\x05\x06")
        || u16_at(end, 4) != 0
        || u16_at(end, 6) != 0
        || u16_at(end, 20) != 0
        || eocd
            .checked_sub(20)
            .is_some_and(|p| &bytes[p..p + 4] == b"PK\x06\x07")
    {
        return Err(malformed.into());
    }
    let count = u16_at(end, 10) as usize;
    let start = u32_at(end, 16) as usize;
    if !(1..=MAX_MEMBERS).contains(&count)
        || u16_at(end, 8) as usize != count
        || start.checked_add(u32_at(end, 12) as usize) != Some(eocd)
    {
        return Err(malformed.into());
    }
    let mut seen = BTreeSet::new();
    let mut ranges = Vec::new();
    let mut cursor = start;
    let mut sum = 0u64;
    let mut result = Vec::new();
    for _ in 0..count {
        let c = bytes
            .get(cursor..eocd)
            .filter(|b| b.len() >= 46)
            .ok_or(malformed)?;
        if &c[..4] != b"PK\x01\x02" || u16_at(c, 34) != 0 {
            return Err(malformed.into());
        }
        let flags = u16_at(c, 8);
        let method = u16_at(c, 10);
        let crc = u32_at(c, 16);
        let compressed = u32_at(c, 20) as usize;
        let size = u32_at(c, 24) as usize;
        let name_len = u16_at(c, 28) as usize;
        let layout = 46 + name_len + u16_at(c, 30) as usize + u16_at(c, 32) as usize;
        let offset = u32_at(c, 42) as usize;
        // Only Deflate, Stored, UTF-8/ASCII, normal compression flags and
        // ordinary optional data descriptors. No encryption or special flags.
        if !matches!(method, 0 | 8)
            || flags & !(0x800 | 0x8 | 0x6) != 0
            || c.len() < layout
            || size as u64 > MESH_PAIR_BYTES
            || compressed > bytes.len()
            || method == 0 && compressed != size
            || size > 0 && (compressed == 0 || size > compressed.saturating_mul(256))
        {
            return Err(malformed.into());
        }
        let raw_name = &c[46..46 + name_len];
        let name = std::str::from_utf8(raw_name).map_err(|_| malformed)?;
        let dir = name.ends_with('/');
        let mode = (u32_at(c, 38) >> 16) & 0xf000;
        if !safe_entry(name, dir)
            || !seen.insert(name.trim_end_matches('/').to_ascii_lowercase())
            || dir && (size != 0 || !matches!(mode, 0 | 0x4000))
            || !dir && !matches!(mode, 0 | 0x8000)
        {
            return Err("ZIP contains an unsafe, linked, or duplicate entry.".into());
        }
        let l = bytes
            .get(offset..start)
            .filter(|b| b.len() >= 30)
            .ok_or(malformed)?;
        let local_name_len = u16_at(l, 26) as usize;
        let local_end = 30 + local_name_len + u16_at(l, 28) as usize;
        if &l[..4] != b"PK\x03\x04"
            || u16_at(l, 6) != flags
            || u16_at(l, 8) != method
            || l.get(30..30 + local_name_len) != Some(raw_name)
            || l.len() < local_end + compressed
            || flags & 8 == 0
                && (u32_at(l, 14) != crc
                    || u32_at(l, 18) as usize != compressed
                    || u32_at(l, 22) as usize != size)
        {
            return Err(malformed.into());
        }
        ranges.push((offset, offset + local_end + compressed));
        sum += size as u64;
        if sum > MAX_DECLARED_TOTAL {
            return Err("ZIP exceeds the declared total expansion limit.".into());
        }
        result.push(Member {
            name: name.into(),
            offset: offset as u64,
            size: size as u64,
            compressed: compressed as u64,
            crc,
        });
        cursor += layout;
    }
    ranges.sort_unstable();
    if cursor != eocd || ranges.windows(2).any(|r| r[0].1 > r[1].0) {
        return Err(malformed.into());
    }
    Ok(result)
}

fn load_archive(scope: &Scope<'_>, archive: &Archive) -> R<CheckedArchive> {
    let name = plain_basename(&archive.file_name)
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        })
        .ok_or("Use a plain ZIP file name from production-model-inbox.")?;
    if !valid_digest(&archive.expected_sha256) {
        return Err("Supply the exact archive SHA-256.".into());
    }
    let path = Path::new(INBOX).join(name);
    let file = scope.open_inbox(&path)?;
    read_archive(file, path, Some(&archive.expected_sha256))
}

fn read_archive(file: File, path: PathBuf, expected: Option<&str>) -> R<CheckedArchive> {
    let stamp = file.metadata().map_err(|_| "Cannot inspect inbox ZIP.")?;
    let size = stamp.len();
    if !(22..=MAX_ARCHIVE).contains(&size) {
        return Err("ZIP must be within the 192 MiB archive limit.".into());
    }
    let mut bytes = Vec::with_capacity((size + 1) as usize);
    file.take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read inbox ZIP.")?;
    if bytes.len() as u64 != size || expected.is_some_and(|sha| digest(&bytes) != sha) {
        return Err("Inbox ZIP SHA-256 or size does not match.".into());
    }
    let members = guarded_directory(&bytes)?;
    let reader = block_on(ZipFileReader::new(bytes))
        .map_err(|_| "Cannot read the bounded ZIP directory.")?;
    if reader.file().zip64()
        || reader.file().entries().len() != members.len()
        || reader
            .file()
            .entries()
            .iter()
            .zip(members)
            .any(|(entry, m)| {
                entry.filename().as_bytes() != m.name.as_bytes()
                    || entry.header_offset() != m.offset
                    || entry.crc32() != m.crc
                    || entry.uncompressed_size() != m.size
                    || entry.compressed_size() != m.compressed
            })
    {
        return Err("ZIP directory does not match the checked member metadata.".into());
    }
    Ok(CheckedArchive {
        reader,
        path,
        stamp,
    })
}

fn member_glb(name: &str) -> bool {
    safe_entry(name, false)
        && Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
}

fn manual_member_format(name: &str) -> Option<&'static str> {
    if member_glb(name) {
        Some("GLB")
    } else if safe_entry(name, false)
        && Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("fbx"))
    {
        Some("FBX")
    } else {
        None
    }
}

impl CheckedArchive {
    fn recheck(&self, scope: &Scope<'_>) -> R<()> {
        let after = scope
            .open_inbox(&self.path)?
            .metadata()
            .map_err(|_| "Cannot recheck inbox ZIP.")?;
        if !same_object(&self.stamp, &after) {
            return Err("Inbox ZIP changed during verification.".into());
        }
        Ok(())
    }

    fn exact(&self, name: &str) -> R<(usize, u64)> {
        if manual_member_format(name).is_none() {
            return Err("Use an exact safe GLB or FBX entry name from the ZIP listing.".into());
        }
        self.exact_member(name)
            .ok_or_else(|| "Selected mesh entry was not found or is empty.".into())
    }

    fn exact_member(&self, name: &str) -> Option<(usize, u64)> {
        self.reader
            .file()
            .entries()
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.filename().as_bytes() == name.as_bytes())
            .map(|(index, entry)| (index, entry.uncompressed_size()))
            .filter(|(_, size)| *size > 0)
    }

    fn decompress(&self, i: usize, size: u64, sha: Option<&str>) -> R<Vec<u8>> {
        let bytes = decode_member(&self.reader, i, size)?;
        if sha.is_some_and(|sha| digest(&bytes) != sha) {
            return Err("ZIP member SHA-256 does not match.".into());
        }
        Ok(bytes)
    }
}

fn decode_member(source: &ZipFileReader, i: usize, size: u64) -> R<Vec<u8>> {
    block_on(async {
        let mut reader = source
            .reader_with_entry(i)
            .await
            .map_err(|_| "Cannot open ZIP member.")?;
        let crc = reader.entry().crc32();
        let mut raw = Vec::with_capacity((size + 1) as usize);
        (&mut reader)
            .take(size + 1)
            .read_to_end(&mut raw)
            .await
            .map_err(|_| "Cannot decode ZIP member.")?;
        if raw.len() as u64 != size || reader.compute_hash() != crc {
            return Err("ZIP member length or CRC does not match.");
        }
        Ok(raw)
    })
    .map_err(Into::into)
}

fn scope<'a>(root: &'a Path, session: &'a str, req: &'a Request) -> R<Scope<'a>> {
    Scope::new(
        root,
        session,
        &req.project_id,
        &req.character_id,
        req.expected_revision,
        &req.expected_source_sha256s,
    )
}

fn segmented_zip_stage(value: Option<&str>) -> R<bool> {
    match value {
        None|Some("receive-mesh")=>Ok(false),
        Some("receive-segments")=>Ok(true),
        _=>Err("Use the exact receive-mesh or receive-segments stage.".into()),
    }
}

pub(crate) fn list_mesh_zip(root: &Path, session: &str, req: Request) -> R<Value> {
    if req.idempotency_key.is_some() {
        return Err("ZIP listing does not take an idempotency key.".into());
    }
    if req.head.is_some() || req.body.is_some() {
        return Err("ZIP listing does not take a head or body selection.".into());
    }
    let segmented = segmented_zip_stage(req.expected_stage.as_deref())?;
    let binding = scope(root, session, &req)?;
    let before = binding.load()?;
    check_empty_for(&before,segmented)?;
    let archive = load_archive(&binding, &req.archive)?;
    let mut verification = "notChecked";
    let entries = if let Some([h, b]) = &req.entry_names {
        if h == b {
            return Err("Choose two distinct ZIP entry names.".into());
        }
        let (hi, hl) = archive.exact(h)?;
        let (bi, bl) = archive.exact(b)?;
        if hl + bl > MESH_PAIR_BYTES {
            return Err("The two selected meshes exceed the 192 MiB total expanded limit.".into());
        }
        let mut entries = Vec::new();
        for (name, index, length) in [(h, hi, hl), (b, bi, bl)] {
            let bytes = archive.decompress(index, length, None)?;
            entries.push(json!({"entryName":name, "sizeBytes":length, "sha256":digest(&bytes),"format":manual_member_format(name)}));
        }
        verification = "lengthAndCrcChecked";
        entries
    } else {
        archive
            .reader
            .file()
            .entries()
            .iter()
            .filter_map(|entry| {
                let name = std::str::from_utf8(entry.filename().as_bytes()).ok()?;
                (manual_member_format(name).is_some()
                    && entry.uncompressed_size() > 0
                    && matches!(
                        entry.compression(),
                        Compression::Stored | Compression::Deflate
                    ))
                .then(|| json!({"entryName":name,"sizeBytes":entry.uncompressed_size(),"format":manual_member_format(name)}))
            })
            .collect::<Vec<_>>()
    };
    if binding.load()? != before {
        return Err("The production route changed during ZIP inspection.".into());
    }
    archive.recheck(&binding)?;
    Ok(json!({
        "projectId":session, "characterId":req.character_id, "archiveSha256":req.archive.expected_sha256,
        "revision":before.revision, "expectedStage":super::STEPS[before.completed].0, "entries":entries, "archiveByteVerification":"sha256Matched",
        "entryByteVerification":verification,
    }))
}

fn staged_zip_result(
    route: &Route, req: &Request, head: &Selection, body: &Selection, segmented: bool,
) -> Value {
    let has_fbx = [head, body].iter().any(|input| manual_member_format(&input.entry_name) == Some("FBX"));
    let models = [(Part::Head, head), (Part::Body, body)].into_iter().map(|(part, input)| {
        let slot = Slot::Mesh(part, segmented);
        let mut row = json!({"slot":slot.key(),"artifact":route.get(slot)});
        if has_fbx {
            row["sourceFormat"] = json!(if manual_member_format(&input.entry_name) == Some("FBX") { "fbx" } else { "glb" });
            row["originalSha256"] = json!(input.expected_sha256);
        }
        row
    }).collect::<Vec<_>>();
    json!({"projectId":req.project_id,"characterId":req.character_id,"revision":route.revision,
        "stage":super::STEPS[route.completed].0,"models":models,"byteVerification":"sha256Matched",
        "archiveSha256":req.archive.expected_sha256,"reviewApproved":false,"stageAdvanced":false,
        "providerOriginVerified":false,"anatomicalRoleVerified":false})
}

pub(crate) fn stage_mesh_zip(root: &Path, session: &str, req: Request) -> R<Value> {
    if req.entry_names.is_some() {
        return Err("Specify head and body instead of listing entryNames when staging.".into());
    }
    let segmented = segmented_zip_stage(req.expected_stage.as_deref())?;
    let binding = scope(root, session, &req)?;
    let head = req
        .head
        .as_ref()
        .ok_or("Choose the exact head GLB or FBX entry.")?;
    let body = req
        .body
        .as_ref()
        .ok_or("Choose the exact body GLB or FBX entry.")?;
    if !valid_digest(&head.expected_sha256)
        || !valid_digest(&body.expected_sha256)
        || head.expected_sha256 == body.expected_sha256
        || head.entry_name == body.entry_name
    {
        return Err("Head and body must be distinct mesh entries with exact SHA-256.".into());
    }
    let receipt = receipt_for(req.idempotency_key.as_deref(), req.expected_revision, &("mesh-zip-pair-v1", &req))?;
    if let Some(exact) = &receipt {
        let current = binding.load_snapshot()?;
        if current.revision == exact.published_revision && current.mesh_pair_receipt.is_some() {
            if current.mesh_pair_receipt.as_ref() != Some(exact) {
                return Err("The exact mesh-pair retry does not match the saved request.".into());
            }
            let _locks = binding.lock_snapshot(&current)?;
            for (part, selected) in [(Part::Head, head), (Part::Body, body)] {
                let slot = Slot::Mesh(part, segmented);
                current.check_stage(slot)?;
                let model = current.get(slot).ok_or("The saved ZIP mesh pair is no longer available.")?;
                super::check_artifact(&binding.folder, model)?;
                if manual_member_format(&selected.entry_name) == Some("FBX") {
                    let key = slot.key();
                    let version = current.items[&key].len() - 1;
                    let source = &current.fbx_inputs.iter()
                        .find(|r| r.slot == key && r.version == version)
                        .ok_or("Missing saved ZIP FBX original.")?.source;
                    if source.sha256 != selected.expected_sha256 {
                        return Err("Saved ZIP FBX original does not match the request.".into());
                    }
                    super::check_artifact(&binding.folder, source)?;
                } else if model.sha256 != selected.expected_sha256 {
                    return Err("Saved ZIP GLB does not match the request.".into());
                }
            }
            return Ok(staged_zip_result(&current, &req, head, body, segmented));
        }
    }
    let route = binding.load()?;
    check_empty_for(&route,segmented)?;
    let mut publication = route.clone();
    publication.mesh_pair_receipt = receipt;
    let archive = load_archive(&binding, &req.archive)?;
    let (hi, hl) = archive.exact(&head.entry_name)?;
    let (bi, bl) = archive.exact(&body.entry_name)?;
    if hl + bl > MESH_PAIR_BYTES {
        return Err("The two selected meshes exceed the 192 MiB total expanded limit.".into());
    }
    let source_stamp = archive.stamp.clone();
    let source_path = archive.path.clone();
    let hb = archive.decompress(hi, hl, Some(&head.expected_sha256))?;
    let bb = archive.decompress(bi, bl, Some(&body.expected_sha256))?;
    drop(archive); // Allocation of decoded geometry need not overlap the ZIP buffer.

    let head_fbx=manual_member_format(&head.entry_name)==Some("FBX");
    let body_fbx=manual_member_format(&body.entry_name)==Some("FBX");
    if head_fbx || body_fbx {
        use super::mesh_fbx::prepare_zip_mesh_fbx;
        let basename=|entry:&str|entry.rsplit('/').next().unwrap_or("").to_owned();
        let next=if head_fbx && body_fbx {
            let h=prepare_zip_mesh_fbx(&basename(&head.entry_name),hb)?;
            let b=prepare_zip_mesh_fbx(&basename(&body.entry_name),bb)?;
            let _locks=binding.lock_for_commit(&route)?;
            check_empty_for(&route,segmented)?;
            let after=binding.open_inbox(&source_path)?.metadata().map_err(|_|"Cannot recheck inbox ZIP.")?;
            if !same_object(&source_stamp,&after){return Err("Inbox ZIP changed during verification.".into());}
            publication.publish_fbx_mesh_pair(&binding.folder,segmented,&h,&b)?
        } else {
            let (fbx_slot, fb, fbx_entry, glb_slot, gb, glb_entry)=if head_fbx {
                (Slot::Mesh(Part::Head,segmented),hb,head,Slot::Mesh(Part::Body,segmented),bb,body)
            } else {
                (Slot::Mesh(Part::Body,segmented),bb,body,Slot::Mesh(Part::Head,segmented),hb,head)
            };
            let scene=glb::parse_staged_bytes(basename(&glb_entry.entry_name).into(),gb)
                .map_err(|_|"The selected ZIP GLB is not a readable self-contained model.")?;
            let a=Artifact {sha256:glb_entry.expected_sha256.clone(),original:basename(&glb_entry.entry_name),
                extension:"glb".into(),bytes:scene.bytes.len() as u64,triangles:Some(scene.triangles)};
            let f=prepare_zip_mesh_fbx(&basename(&fbx_entry.entry_name),fb)?;
            let _locks=binding.lock_for_commit(&route)?;
            check_empty_for(&route,segmented)?;
            let after=binding.open_inbox(&source_path)?.metadata().map_err(|_|"Cannot recheck inbox ZIP.")?;
            if !same_object(&source_stamp,&after){return Err("Inbox ZIP changed during verification.".into());}
            publication.publish_mixed_mesh_pair(&binding.folder,fbx_slot,&f,glb_slot,&a,&scene.bytes)?
        };
        return Ok(staged_zip_result(&next, &req, head, body, segmented));
    }
    let mut parsed = Vec::new();
    for (role, input, bytes) in [(Part::Head, head, hb), (Part::Body, body, bb)] {
        let label = input
            .entry_name
            .rsplit('/')
            .next()
            .unwrap_or(&input.entry_name);
        let scene = glb::parse_staged_bytes(label.into(), bytes).map_err(|_| {
            format!(
                "The {} entry must be a readable self-contained GLB.",
                role.key()
            )
        })?;
        let artifact = Artifact {
            sha256: input.expected_sha256.clone(),
            original: label.into(),
            extension: "glb".into(),
            bytes: scene.bytes.len() as u64,
            triangles: Some(scene.triangles),
        };
        parsed.push((Slot::Mesh(role, segmented), artifact, scene.bytes));
    }
    let _locks = binding.lock_for_commit(&route)?;
    check_empty_for(&route,segmented)?;
    let after = binding
        .open_inbox(&source_path)?
        .metadata()
        .map_err(|_| "Cannot recheck inbox ZIP.")?;
    if !same_object(&source_stamp, &after) {
        return Err("Inbox ZIP changed during verification.".into());
    }
    let records = parsed
        .iter()
        .map(|(slot, a, bytes)| (*slot, a, bytes.as_slice()))
        .collect::<Vec<_>>();
    let next = publication.record_ingest_set(&binding.folder, &records)
        .map_err(|_| "Could not publish both GLBs in native production storage.")?;
    Ok(staged_zip_result(&next, &req, head, body, segmented))
}

pub(crate) const ASSET_ZIP_BYTES: u64 = MAX_ARCHIVE;

pub(crate) fn asset_zip_model_format(name: &str) -> Option<&'static str> {
    manual_member_format(name).or_else(|| {
        (safe_entry(name, false)
            && Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("obj")))
        .then_some("OBJ")
    })
}

/// Virtual OBJ root inside one immutable, fully checked ZIP. Only the exact
/// requested dependency is read; no package filename is written to disk.
pub(super) struct AssetZipObjReader {
    reader: ZipFileReader,
    prefix: String,
}

impl AssetZipObjReader {
    pub fn read(&self, path: &str, max_bytes: u64) -> R<Vec<u8>> {
        let name = format!("{}{path}", self.prefix);
        if !safe_entry(&name, false) {
            return Err("OBJ/MTL dependencies must use safe local relative paths.".into());
        }
        let (i, entry) = self
            .reader
            .file()
            .entries()
            .iter()
            .enumerate()
            .find(|(_, e)| e.filename().as_bytes() == name.as_bytes())
            .ok_or_else(|| {
                format!("Required ZIP OBJ package file is missing (case-sensitive): {name}")
            })?;
        let size = entry.uncompressed_size();
        if size == 0 || size > max_bytes {
            return Err(
                "ZIP OBJ package exceeds its input limits or contains an empty file.".into(),
            );
        }
        decode_member(&self.reader, i, size)
    }
}

/// Refuse conflicting namespace types and aliases even when the intent is a
/// virtual read, so accepted packages have one portable layout.
fn check_asset_namespace(reader: &ZipFileReader) -> R<()> {
    let mut paths = BTreeMap::<String, (&str, bool)>::new();
    for entry in reader.file().entries() {
        let full =
            std::str::from_utf8(entry.filename().as_bytes()).map_err(|_| "Invalid ZIP path.")?;
        let clean = full.trim_end_matches('/');
        for node in clean
            .match_indices('/')
            .map(|(i, _)| (&clean[..i], true))
            .chain(std::iter::once((clean, full.ends_with('/'))))
        {
            if let Some(prior) = paths.insert(node.0.to_ascii_lowercase(), node)
                && prior != node
            {
                return Err("ZIP contains conflicting file, folder or letter-case paths.".into());
            }
        }
    }
    Ok(())
}

pub(crate) fn asset_zip_obj_original(entry: &str, name: &str) -> bool {
    let prefix = entry.rsplit_once('/').map_or("", |(prefix, _)| prefix);
    let joined = if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    };
    safe_entry(&joined, false)
}

pub(crate) struct AssetZipCheck {
    path: PathBuf,
    stamp: Metadata,
}

impl AssetZipCheck {
    pub fn check(&self) -> R<()> {
        let after = open_user_file(&self.path)?
            .metadata()
            .map_err(|_| "Cannot recheck the selected ZIP.")?;
        if !same_object(&self.stamp, &after) {
            return Err("The selected ZIP changed. Choose it again.".into());
        }
        Ok(())
    }
}

pub(crate) struct AssetZipSnapshot {
    archive: CheckedArchive,
    pub entry: String,
    pub archive_sha256: String,
    pub member_sha256: String,
    pub member_bytes: u64,
    pub fbx: Option<Vec<u8>>,
    pub obj: Option<super::mesh_obj::ObjSourceSnapshot>,
}

impl AssetZipSnapshot {
    pub fn from_path(path: &Path, budget: u64) -> R<(Self, glb::Scene)> {
        let filename = path.file_name().ok_or("Select a local ZIP file.")?;
        let parent = projects::directory(path.parent().ok_or("Missing ZIP directory.")?)?;
        let path = parent.join(filename);
        let file = open_user_file(&path)?;
        Self::from_file(file, path, budget, None)
    }

    pub(crate) fn from_inbox(
        root: &Path, relative: &Path, budget: u64, expected: &str,
    ) -> R<(Self, glb::Scene)> {
        let file = projects::open_regular_member(root, relative)?;
        Self::from_file(file, root.join(relative), budget, Some(expected))
    }

    fn from_file(file: File, path: PathBuf, budget: u64, expected: Option<&str>) -> R<(Self, glb::Scene)> {
        if file.metadata().map_err(|e| e.to_string())?.len() > budget {
            return Err("The combined imported and derived asset files exceed 1 GiB.".into());
        }
        let archive = read_archive(file, path, expected)?;
        check_asset_namespace(&archive.reader)?;
        let entries = archive.reader.file().entries();
        let models = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let name = std::str::from_utf8(e.filename().as_bytes()).ok()?;
                Some((
                    i,
                    name,
                    asset_zip_model_format(name)?,
                    e.uncompressed_size(),
                ))
            })
            .collect::<Vec<_>>();
        let &[(index, name, format, size)] = models.as_slice() else {
            return Err(format!(
                "ZIP must contain exactly one FBX, GLB or OBJ model; found {}.",
                models.len()
            ));
        };
        if size == 0 {
            return Err("The model inside this ZIP is empty.".into());
        }
        if (archive.reader.data().len() as u64).saturating_add(size) > budget {
            return Err("The combined imported and derived asset files exceed 1 GiB.".into());
        }
        // Check the CRC of ignored members without allocating buffers or ever
        // writing them to disk. The shared scanner already caps their total.
        for (i, e) in entries.iter().enumerate().filter(|(i, _)| *i != index) {
            block_on(async {
                let mut reader = archive
                    .reader
                    .reader_with_entry(i)
                    .await
                    .map_err(|_| "Cannot open ZIP member.")?;
                let count = futures_lite::io::copy(
                    (&mut reader).take(e.uncompressed_size() + 1),
                    futures_lite::io::sink(),
                )
                .await
                .map_err(|_| "Cannot decode ZIP member.")?;
                if count != e.uncompressed_size() || reader.compute_hash() != e.crc32() {
                    return Err("ZIP member length or CRC does not match.");
                }
                Ok(())
            })?;
        }
        let archive_sha256 = digest(archive.reader.data());
        let (prefix, label) = name
            .rsplit_once('/')
            .map_or((String::new(), name), |(dir, label)| {
                (format!("{dir}/"), label)
            });
        let (scene, member_sha256, fbx, obj) = if format == "OBJ" {
            let source = super::mesh_obj::ObjSourceSnapshot::from_asset_zip(
                AssetZipObjReader {
                    reader: archive.reader.clone(),
                    prefix,
                },
                label,
                budget - archive.reader.data().len() as u64,
            )?;
            let hash = source
                .originals()
                .find(|(a, _)| a.extension == "obj" && a.original == label)
                .ok_or("Missing exact ZIP OBJ original.")?
                .0
                .sha256
                .clone();
            (source.scene()?, hash, None, Some(source))
        } else {
            let bytes = archive.decompress(index, size, None)?;
            let hash = digest(&bytes);
            if format == "FBX" {
                (
                    super::mesh_fbx::asset_zip_fbx_scene(label, &bytes, &hash)?,
                    hash,
                    Some(bytes),
                    None,
                )
            } else {
                (
                    glb::parse_staged_bytes(label.into(), bytes)
                        .map_err(|_| "The ZIP model is not a readable self-contained GLB.")?,
                    hash,
                    None,
                    None,
                )
            }
        };
        Ok((
            Self {
                entry: name.into(),
                archive_sha256,
                member_sha256,
                member_bytes: size,
                fbx,
                obj,
                archive,
            },
            scene,
        ))
    }

    pub fn bytes(&self) -> &[u8] {
        self.archive.reader.data()
    }

    pub(crate) fn check_inbox_source(&self) -> R<()> {
        let current=open_user_file(&self.archive.path)?.metadata()
            .map_err(|_|"Cannot recheck the selected ZIP.")?;
        if !same_object(&self.archive.stamp,&current){return Err("The selected ZIP changed. Choose it again.".into());}
        Ok(())
    }
    pub fn into_check(self) -> AssetZipCheck {
        AssetZipCheck {
            path: self.archive.path,
            stamp: self.archive.stamp,
        }
    }
}

/// User-selected ZIP outside the managed inbox. Keep the exact inspected
/// buffer while offering an explicit choice; do not extract sidecars.
pub(crate) struct UserMeshZip {
    checked: CheckedArchive,
    pub names: Vec<String>,
    pub label: String,
    pub slot: Slot,
    revision: u64,
}

fn open_user_file(path: &Path) -> R<File> {
    let name = path.file_name().ok_or("Select a local ZIP file.")?;
    let parent = path.parent().ok_or("Select a local ZIP file.")?;
    projects::open_regular_member(parent, Path::new(name))
        .map_err(|_| "Cannot open the selected ZIP as a regular local file.".into())
}

pub(crate) fn open_user_mesh_zip(route: &super::Route, slot: Slot, path: &Path) -> R<UserMeshZip> {
    route.check_stage(slot)?;
    if !matches!(slot, Slot::Mesh(..))
        || !path.is_absolute()
        || !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        return Err("Choose a local ZIP containing a self-contained GLB or binary FBX.".into());
    }
    let file_name = path.file_name().ok_or("Choose a local ZIP file.")?;
    let parent = path
        .parent()
        .ok_or("Cannot locate the selected ZIP folder.")?
        .canonicalize()
        .map_err(|_| "Cannot locate the selected ZIP folder.")?;
    let path = parent.join(file_name);
    let checked = read_archive(open_user_file(&path)?, path.clone(), None)?;
    let names = checked
        .reader
        .file()
        .entries()
        .iter()
        .filter_map(|entry| {
            let name = std::str::from_utf8(entry.filename().as_bytes()).ok()?;
            (manual_member_format(name).is_some() && entry.uncompressed_size() > 0)
                .then(|| name.to_owned())
        })
        .collect::<Vec<_>>();
    if names.is_empty() {
        return Err("This ZIP contains no GLB or FBX model to choose.".into());
    }
    Ok(UserMeshZip {
        checked,
        names,
        label: file_name
            .to_string_lossy()
            .chars()
            .filter(|c| !c.is_control())
            .take(160)
            .collect(),
        slot,
        revision: route.revision,
    })
}

impl UserMeshZip {
    pub fn format(&self, name: &str) -> R<&'static str> {
        if self.names.iter().any(|entry| entry == name) {
            manual_member_format(name).ok_or("This ZIP member is not a supported model.".into())
        } else {
            Err("Choose an exact model entry name from this ZIP listing.".into())
        }
    }

    fn recheck_user_archive(&self) -> R<()> {
        let after = open_user_file(&self.checked.path)?
            .metadata()
            .map_err(|_| "Cannot recheck the selected ZIP.")?;
        if !same_object(&self.checked.stamp, &after) {
            return Err("The selected ZIP changed. Choose it again.".into());
        }
        Ok(())
    }

    pub fn import(
        &self,
        root: &Path,
        project: &str,
        character: &str,
        refs: &[String],
        name: &str,
    ) -> R<super::Route> {
        let binding = Scope::new(root, project, project, character, self.revision, refs)?;
        let route = binding.load()?;
        route.check_stage(self.slot)?;
        let format = self.format(name)?;
        self.recheck_user_archive()?;
        let (index, size) = self
            .checked
            .exact_member(name)
            .ok_or("The selected ZIP member is missing or empty.")?;
        let bytes = self.checked.decompress(index, size, None)?;
        let label = name.rsplit('/').next().unwrap_or(name);
        if format == "FBX" {
            let prepared = prepare_zip_mesh_fbx(label, bytes)?;
            let _locks = binding.lock_for_commit(&route)?;
            self.recheck_user_archive()?;
            return route.publish_prepared_fbx(&binding.folder, self.slot, prepared);
        }
        let sha256 = digest(&bytes);
        let scene = glb::parse_staged_bytes(label.into(), bytes)
            .map_err(|_| "The selected ZIP entry is not a readable self-contained GLB.")?;
        let artifact = Artifact {
            sha256,
            original: label.into(),
            extension: "glb".into(),
            bytes: scene.bytes.len() as u64,
            triangles: Some(scene.triangles),
        };
        let _locks = binding.lock_for_commit(&route)?;
        self.recheck_user_archive()?;
        route.record_ingest_set(&binding.folder, &[(self.slot, &artifact, &scene.bytes)])
    }
}

#[cfg(test)]
mod manual_tests {
    use super::*;

    #[test]
    fn manual_zip_adds_safe_fbx_without_widening_mcp_glb_selection() {
        assert_eq!(manual_member_format("Part 1/Source.FBX"), Some("FBX"));
        assert!(!member_glb("Part 1/Source.FBX"));
        assert_eq!(manual_member_format("Part 1/Source.GLB"), Some("GLB"));
        assert!(member_glb("Part 1/Source.GLB"));
        for name in ["../bad.fbx", "nested/folder.fbx/", "Model.obj", "next.zip"] {
            assert_eq!(manual_member_format(name), None);
        }
    }
}
