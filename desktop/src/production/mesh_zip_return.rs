//! Inspect and read only explicitly named members; never extract to a path.
use super::mesh_pair_return::{INBOX, MESH_PAIR_BYTES, check_empty, publish_pair};
use super::staged_return::{Scope, plain_basename};
use super::{Artifact, Part, R, Slot, digest, valid_digest};
use crate::{glb, viewer_inspect::same_object};
use async_zip::{Compression, base::read::mem::ZipFileReader};
use futures_lite::{future::block_on, io::AsyncReadExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::Metadata;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_ARCHIVE: u64 = 192 * 1024 * 1024;
const MAX_MEMBERS: usize = 128;
const MAX_DECLARED_TOTAL: u64 = 384 * 1024 * 1024;

#[derive(Deserialize)]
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
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Archive {
    file_name: String,
    expected_sha256: String,
}

#[derive(Deserialize)]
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
    let stamp = file.metadata().map_err(|_| "Cannot inspect inbox ZIP.")?;
    let size = stamp.len();
    if !(22..=MAX_ARCHIVE).contains(&size) {
        return Err("ZIP must be within the 192 MiB archive limit.".into());
    }
    let mut bytes = Vec::with_capacity((size + 1) as usize);
    file.take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read inbox ZIP.")?;
    if bytes.len() as u64 != size || digest(&bytes) != archive.expected_sha256 {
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
        if !member_glb(name) {
            return Err("Use an exact safe GLB entry name from the ZIP listing.".into());
        }
        self.reader
            .file()
            .entries()
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.filename().as_bytes() == name.as_bytes())
            .map(|(index, entry)| (index, entry.uncompressed_size()))
            .filter(|(_, size)| *size > 0)
            .ok_or_else(|| "Selected GLB entry was not found or is empty.".into())
    }

    fn decompress(&self, i: usize, size: u64, sha: Option<&str>) -> R<Vec<u8>> {
        let bytes = block_on(async {
            let mut reader = self
                .reader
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
        })?;
        if sha.is_some_and(|sha| digest(&bytes) != sha) {
            return Err("ZIP member SHA-256 does not match.".into());
        }
        Ok(bytes)
    }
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

pub(crate) fn list_mesh_zip(root: &Path, session: &str, req: Request) -> R<Value> {
    if req.head.is_some() || req.body.is_some() {
        return Err("ZIP listing does not take a head or body selection.".into());
    }
    let binding = scope(root, session, &req)?;
    let before = binding.load()?;
    check_empty(&before)?;
    let archive = load_archive(&binding, &req.archive)?;
    let mut verification = "notChecked";
    let entries = if let Some([h, b]) = &req.entry_names {
        if h == b {
            return Err("Choose two distinct ZIP entry names.".into());
        }
        let (hi, hl) = archive.exact(h)?;
        let (bi, bl) = archive.exact(b)?;
        if hl + bl > MESH_PAIR_BYTES {
            return Err("The two selected GLBs exceed the 192 MiB total expanded limit.".into());
        }
        let mut entries = Vec::new();
        for (name, index, length) in [(h, hi, hl), (b, bi, bl)] {
            let bytes = archive.decompress(index, length, None)?;
            entries.push(json!({"entryName":name, "sizeBytes":length, "sha256":digest(&bytes)}));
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
                (member_glb(name)
                    && entry.uncompressed_size() > 0
                    && matches!(
                        entry.compression(),
                        Compression::Stored | Compression::Deflate
                    ))
                .then(|| json!({"entryName":name,"sizeBytes":entry.uncompressed_size()}))
            })
            .collect::<Vec<_>>()
    };
    if binding.load()? != before {
        return Err("The production route changed during ZIP inspection.".into());
    }
    archive.recheck(&binding)?;
    Ok(json!({
        "projectId":session, "characterId":req.character_id, "archiveSha256":req.archive.expected_sha256,
        "revision":before.revision, "entries":entries, "archiveByteVerification":"sha256Matched",
        "entryByteVerification":verification,
    }))
}

pub(crate) fn stage_mesh_zip(root: &Path, session: &str, req: Request) -> R<Value> {
    if req.entry_names.is_some() {
        return Err("Specify head and body instead of listing entryNames when staging.".into());
    }
    let binding = scope(root, session, &req)?;
    let head = req
        .head
        .as_ref()
        .ok_or("Choose the exact head GLB entry.")?;
    let body = req
        .body
        .as_ref()
        .ok_or("Choose the exact body GLB entry.")?;
    if !valid_digest(&head.expected_sha256)
        || !valid_digest(&body.expected_sha256)
        || head.expected_sha256 == body.expected_sha256
        || head.entry_name == body.entry_name
    {
        return Err("Head and body must be distinct GLB entries with exact SHA-256.".into());
    }
    let route = binding.load()?;
    check_empty(&route)?;
    let archive = load_archive(&binding, &req.archive)?;
    let (hi, hl) = archive.exact(&head.entry_name)?;
    let (bi, bl) = archive.exact(&body.entry_name)?;
    if hl + bl > MESH_PAIR_BYTES {
        return Err("The two selected GLBs exceed the 192 MiB total expanded limit.".into());
    }
    let source_stamp = archive.stamp.clone();
    let source_path = archive.path.clone();
    let hb = archive.decompress(hi, hl, Some(&head.expected_sha256))?;
    let bb = archive.decompress(bi, bl, Some(&body.expected_sha256))?;
    drop(archive); // Allocation of decoded geometry need not overlap the ZIP buffer.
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
        parsed.push((Slot::Mesh(role, false), artifact, scene.bytes));
    }
    let _locks = binding.lock_for_commit(&route)?;
    check_empty(&route)?;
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
    let mut result = publish_pair(&binding, &route, session, &req.character_id, &records)?;
    result["archiveSha256"] = json!(req.archive.expected_sha256);
    Ok(result)
}
