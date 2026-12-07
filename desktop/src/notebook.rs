//! Project-local private notes. This module is deliberately not exposed to MCP,
//! project search, project prompts, or report/share exports.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions, symlink_metadata};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FILE: &str = "private-notebook.json";
const LOCK: &str = ".private-notebook.lock";
const VERSION: u32 = 1;
pub const MAX_TITLE_CHARS: usize = 240;
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
const MAX_BOOK_BYTES: u64 = 20 * 1024 * 1024;
const MAX_NOTES: usize = 2048;
const MAX_SPANS: usize = 20_000;

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<Span>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub marks: u8,
}

impl Document {
    fn valid(&self) -> bool {
        if self.text.len() > MAX_TEXT_BYTES
            || self.spans.len() > MAX_SPANS
            || self.text.contains(['\r', '\0'])
        {
            return false;
        }
        let mut end = 0;
        for span in &self.spans {
            if span.marks == 0
                || span.marks & !(BOLD | ITALIC) != 0
                || span.start < end
                || span.end <= span.start
                || span.end > self.text.len()
                || !self.text.is_char_boundary(span.start)
                || !self.text.is_char_boundary(span.end)
            {
                return false;
            }
            end = span.end;
        }
        serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= MAX_DOCUMENT_BYTES)
    }

    pub fn marks_at(&self, index: usize) -> u8 {
        self.spans
            .get(self.spans.partition_point(|s| s.end <= index))
            .filter(|s| s.start <= index)
            .map_or(0, |s| s.marks)
    }

    pub fn all_marked(&self, range: Range<usize>, mark: u8) -> bool {
        if range.is_empty() {
            return false;
        }
        let mut covered = range.start;
        for s in &self.spans[self.spans.partition_point(|s| s.end <= covered)..] {
            if s.start > covered || s.marks & mark == 0 {
                break;
            }
            covered = s.end;
            if covered >= range.end {
                return true;
            }
        }
        false
    }

    /// Preserves unselected marks and gives inserted characters the current
    /// typing style. Ranges are UTF-8 byte ranges obtained from the native editor.
    pub fn replace(&self, range: Range<usize>, value: &str, marks: u8) -> Option<Self> {
        if self.text.get(range.clone()).is_none() {
            return None;
        }
        if self.text.len() - range.len() + value.len() > MAX_TEXT_BYTES {
            return None;
        }
        let mut text = self.text.clone();
        text.replace_range(range.clone(), value);
        let mut spans = Vec::new();
        for s in self
            .spans
            .iter()
            .copied()
            .take_while(|s| s.start < range.start)
        {
            push(&mut spans, s.start, s.end.min(range.start), s.marks);
        }
        let new_end = range.start + value.len();
        push(&mut spans, range.start, new_end, marks);
        for s in self.spans.iter().copied().filter(|s| s.end > range.end) {
            push(
                &mut spans,
                new_end + s.start.max(range.end) - range.end,
                new_end + s.end - range.end,
                s.marks,
            );
        }
        let next = Self { text, spans };
        next.valid().then_some(next)
    }

    pub fn toggle(&self, range: Range<usize>, mark: u8) -> Option<Self> {
        if range.is_empty() || self.text.get(range.clone()).is_none() {
            return None;
        }
        let add = !self.all_marked(range.clone(), mark);
        let mut borders = vec![range.start, range.end];
        for s in &self.spans {
            borders.extend([s.start, s.end]);
        }
        borders.sort_unstable();
        borders.dedup();
        let mut spans = Vec::new();
        for w in borders.windows(2) {
            let (start, end) = (w[0], w[1]);
            let mut marks = self.marks_at(start);
            if start >= range.start && end <= range.end {
                marks = if add { marks | mark } else { marks & !mark };
            }
            push(&mut spans, start, end, marks);
        }
        let next = Self {
            text: self.text.clone(),
            spans,
        };
        next.valid().then_some(next)
    }
}

fn push(spans: &mut Vec<Span>, start: usize, end: usize, marks: u8) {
    if start >= end || marks == 0 {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.end == start
        && last.marks == marks
    {
        last.end = end;
    } else {
        spans.push(Span { start, end, marks });
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub document: Document,
    pub revision: u64,
    pub created: u64,
    pub updated: u64,
}

#[derive(Default, Debug)]
pub struct Notebook {
    pub notes: Vec<Note>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileData {
    version: u32,
    notes: Vec<Note>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Unavailable,
    Busy,
    Conflict,
}
impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Self::Invalid => "Notebook content is invalid or exceeds its limit.",
            Self::Unavailable => "The private notebook could not be opened or saved.",
            Self::Busy => "The notebook is busy. Try again.",
            Self::Conflict => "This note changed elsewhere. Save your draft as a new note.",
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty()
        && title.chars().count() <= MAX_TITLE_CHARS
        && !title.chars().any(|c| c.is_control())
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn regular(metadata: &std::fs::Metadata) -> bool {
    let okay = metadata.is_file() && !metadata.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Don't read through reparse points, even when they aren't symlinks.
        okay && metadata.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    okay
}

fn disk(root: &Path) -> Result<FileData> {
    let path = root.join(FILE);
    let meta = match symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(FileData {
                version: VERSION,
                notes: vec![],
            });
        }
        Err(_) => return Err(Error::Unavailable),
    };
    if !regular(&meta) || meta.len() > MAX_BOOK_BYTES {
        return Err(Error::Invalid);
    }
    let file = File::open(path).map_err(|_| Error::Unavailable)?;
    let mut bytes = vec![];
    file.take(MAX_BOOK_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Unavailable)?;
    if bytes.len() as u64 > MAX_BOOK_BYTES {
        return Err(Error::Invalid);
    }
    let value: FileData = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
    let mut ids = BTreeSet::new();
    if value.version != VERSION
        || value.notes.len() > MAX_NOTES
        || value.notes.iter().any(|note| {
            !valid_id(&note.id)
                || !ids.insert(&note.id)
                || !valid_title(&note.title)
                || !note.document.valid()
                || note.updated < note.created
        })
    {
        return Err(Error::Invalid);
    }
    Ok(value)
}

/// The root is a project directory, not the file path. A missing notebook is valid.
pub fn validate(root: &Path) -> Result<()> {
    disk(root).map(|_| ())
}

impl Notebook {
    pub fn open(root: &Path) -> Result<Self> {
        let mut notes = disk(root)?.notes;
        notes.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then(b.id.cmp(&a.id)));
        Ok(Self { notes })
    }

    pub fn create(root: &Path, title: &str, document: Document) -> Result<Note> {
        let title = title.trim();
        if !valid_title(title) || !document.valid() {
            return Err(Error::Invalid);
        }
        change(root, |notes| {
            if notes.len() >= MAX_NOTES {
                return Err(Error::Invalid);
            }
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = loop {
                let serial = NEXT.fetch_add(1, Ordering::Relaxed);
                let ns = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let hash = format!(
                    "{:x}",
                    Sha256::digest(format!("{}:{ns}:{serial}", std::process::id()))
                );
                let id = hash[..32].to_owned();
                if !notes.iter().any(|n| n.id == id) {
                    break id;
                }
            };
            let now = now();
            let note = Note {
                id,
                title: title.into(),
                document,
                revision: 0,
                created: now,
                updated: now,
            };
            notes.push(note.clone());
            Ok(note)
        })
    }

    pub fn update(
        root: &Path,
        id: &str,
        revision: u64,
        title: &str,
        document: Document,
    ) -> Result<Note> {
        let title = title.trim();
        if !valid_title(title) || !document.valid() {
            return Err(Error::Invalid);
        }
        change(root, |notes| {
            let note = notes
                .iter_mut()
                .find(|n| n.id == id)
                .ok_or(Error::Conflict)?;
            if note.revision != revision {
                return Err(Error::Conflict);
            }
            if note.title != title || note.document != document {
                note.revision = note.revision.checked_add(1).ok_or(Error::Invalid)?;
                note.title = title.into();
                note.document = document;
                note.updated = note.updated.max(now());
            }
            Ok(note.clone())
        })
    }

    pub fn delete(root: &Path, id: &str, revision: u64) -> Result<()> {
        change(root, |notes| {
            let i = notes
                .iter()
                .position(|n| n.id == id && n.revision == revision)
                .ok_or(Error::Conflict)?;
            notes.remove(i);
            Ok(())
        })
    }
}

fn change<T>(root: &Path, edit: impl FnOnce(&mut Vec<Note>) -> Result<T>) -> Result<T> {
    let path = root.join(LOCK);
    match symlink_metadata(&path) {
        Ok(meta) if !regular(&meta) => return Err(Error::Invalid),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(Error::Unavailable),
        _ => {}
    }
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let lock = opts.open(&path).map_err(|_| Error::Unavailable)?;
    lock.try_lock().map_err(|_| Error::Busy)?;
    let mut data = disk(root)?;
    let outcome = edit(&mut data.notes)?;
    let bytes = serde_json::to_vec(&data).map_err(|_| Error::Invalid)?;
    if bytes.len() as u64 > MAX_BOOK_BYTES {
        return Err(Error::Invalid);
    }
    let mut file = tempfile::NamedTempFile::new_in(root).map_err(|_| Error::Unavailable)?;
    file.write_all(&bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| Error::Unavailable)?;
    file.persist(root.join(FILE))
        .map_err(|_| Error::Unavailable)?;
    #[cfg(unix)]
    let _ = File::open(root).and_then(|f| f.sync_all());
    drop(lock);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notebook_is_scoped_and_stale_edits_do_not_overwrite_newer_notes() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let initial = Notebook::create(a.path(), "A", Document::default()).unwrap();
        let rich = Document::default()
            .replace(0..0, "Один\nдва", BOLD)
            .unwrap();
        let updated = Notebook::update(a.path(), &initial.id, 0, "Title", rich.clone()).unwrap();
        assert_eq!(updated.revision, 1);
        assert!(Notebook::open(b.path()).unwrap().notes.is_empty());
        assert_eq!(Notebook::open(a.path()).unwrap().notes, [updated.clone()]);
        assert_eq!(
            Notebook::update(a.path(), &initial.id, 0, "stale", Document::default()),
            Err(Error::Conflict)
        );
        assert_eq!(
            Notebook::delete(a.path(), &initial.id, 0),
            Err(Error::Conflict)
        );
        let copy = Notebook::create(a.path(), "Copy", rich).unwrap();
        assert_ne!(copy.id, initial.id);
        Notebook::delete(a.path(), &updated.id, updated.revision).unwrap();
        assert_eq!(Notebook::open(a.path()).unwrap().notes, [copy]);
    }

    #[test]
    fn formatting_composes_without_splitting_utf8_or_leaking_to_outside_selection() {
        let base = Document::default().replace(0..0, "a🖋z", 0).unwrap();
        assert!(base.toggle(2..4, BOLD).is_none());
        let bold = base.toggle(1..5, BOLD).unwrap();
        let both = bold.toggle(1..6, ITALIC).unwrap();
        assert_eq!(both.marks_at(0), 0);
        assert_eq!(both.marks_at(1), ITALIC | BOLD);
        assert_eq!(both.marks_at(5), ITALIC);
        let merged = both.replace(1..5, "ёж", ITALIC).unwrap();
        assert_eq!(merged.text, "aёжz");
        assert_eq!(
            merged.spans,
            [Span {
                start: 1,
                end: 6,
                marks: ITALIC
            }]
        );
        assert!(merged.toggle(1..6, ITALIC).unwrap().spans.is_empty());
    }

    #[test]
    fn rejects_corruption_without_reflecting_contents_or_replacing_private_file() {
        let env = tempfile::tempdir().unwrap();
        let content = b"secret: malformed";
        std::fs::write(env.path().join(FILE), content).unwrap();
        assert_eq!(validate(env.path()), Err(Error::Invalid));
        assert_eq!(
            Notebook::create(env.path(), "draft", Document::default()),
            Err(Error::Invalid)
        );
        assert_eq!(std::fs::read(env.path().join(FILE)).unwrap(), content);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_notebook() {
        let env = tempfile::tempdir().unwrap();
        let separate = tempfile::NamedTempFile::new().unwrap();
        std::os::unix::fs::symlink(separate.path(), env.path().join(FILE)).unwrap();
        assert_eq!(validate(env.path()), Err(Error::Invalid));
    }
}
