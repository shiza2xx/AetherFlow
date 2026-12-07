//! Per-project Unity evidence. This module records only supplied, locally verified files;
//! it does not pretend to run Unity or to verify human claims in a report.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::{NamedTempFile, TempDir};

pub const INDEX: &str = "unity-reports.json";
pub const MEDIA: &str = "unity-report-media";
const MAX_INDEX: u64 = 8 * 1024 * 1024;
const MAX_REPORTS: usize = 2000;
const MAX_IMAGE: u64 = 32 * 1024 * 1024;
const MAX_VIDEO: u64 = 128 * 1024 * 1024;
type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    Before,
    After,
    Gif,
    Video,
    BeforeVideo,
    AfterVideo,
}

impl Role {
    pub const IMAGE_PAIR: [Self; 2] = [Self::Before, Self::After];
    pub const VIDEO_PAIR: [Self; 2] = [Self::BeforeVideo, Self::AfterVideo];
    pub fn label(self) -> &'static str {
        match self {
            Self::Before => "Before",
            Self::After => "After",
            Self::Gif => "GIF",
            Self::Video => "Legacy after video",
            Self::BeforeVideo => "Before video",
            Self::AfterVideo => "After video",
        }
    }
    pub fn video(self) -> bool {
        matches!(self, Self::Video | Self::BeforeVideo | Self::AfterVideo)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Category {
    #[default]
    General,
    Shader,
    Mechanic,
    Scene,
    #[serde(rename = "Bug fix")]
    BugFix,
    Performance,
    Other,
}

impl Category {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Shader,
        Self::Mechanic,
        Self::Scene,
        Self::BugFix,
        Self::Performance,
        Self::Other,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Shader => "Shader",
            Self::Mechanic => "Mechanic",
            Self::Scene => "Scene",
            Self::BugFix => "Bug fix",
            Self::Performance => "Performance",
            Self::Other => "Other",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewRequest {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub evidence: BTreeMap<Role, PathBuf>,
    #[serde(default)]
    pub missing_evidence: BTreeMap<Role, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publish {
    pub name: String,
    pub summary: String,
    pub unity_project_path: PathBuf,
    #[serde(default)]
    pub project_id: Option<String>,
    pub category: Category,
    #[serde(default)]
    pub checks: Vec<String>,
    #[serde(default)]
    pub task_ids: Vec<String>,
    #[serde(default)]
    pub evidence: BTreeMap<Role, PathBuf>,
    #[serde(default)]
    pub missing_evidence: BTreeMap<Role, String>,
    #[serde(default)]
    pub video_views: Option<Vec<ViewRequest>>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftRequest {
    pub name: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub category: Category,
    #[serde(default)]
    pub checks: Vec<String>,
    #[serde(default)]
    pub task_ids: Vec<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftAttachment {
    pub id: String,
    pub project_id: Option<String>,
    pub expected_revision: u64,
    pub evidence: BTreeMap<Role, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftOrigin {
    key: String,
    fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Replacement {
    pub id: String,
    pub expected_revision: u64,
    pub role: Role,
    pub path: PathBuf,
    pub reason: String,
    pub idempotency_key: String,
    pub view_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Media {
    pub sha256: String,
    pub name: String,
    pub extension: String,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    pub frame_count: Option<u32>,
    pub duration_ms: Option<u32>,
}

impl Media {
    pub fn relative_path(&self) -> PathBuf {
        Path::new(MEDIA).join(format!("{}.{}", self.sha256, self.extension))
    }
    pub fn valid_path(path: &Path) -> bool {
        let Some(file) = path
            .strip_prefix(MEDIA)
            .ok()
            .filter(|p| p.components().count() == 1)
        else {
            return false;
        };
        let Some((hash, ext)) = file.to_str().and_then(|s| s.rsplit_once('.')) else {
            return false;
        };
        valid_hash(hash) && matches!(ext, "png" | "jpg" | "webp" | "gif" | "mp4")
    }
    fn valid(&self) -> bool {
        Self::valid_path(&self.relative_path())
            && visible(&self.name, 1, 200, false)
            && self.bytes > 0
            && self.bytes
                <= if self.extension == "mp4" {
                    MAX_VIDEO
                } else {
                    MAX_IMAGE
                }
            && self.width > 0
            && self.height > 0
            && match self.extension.as_str() {
                "mp4" => {
                    self.width <= 1920
                        && self.height <= 1920
                        && u64::from(self.width) * u64::from(self.height) <= 2_073_600
                        && self.frame_count.is_some_and(|n| n >= 2)
                        && self.duration_ms.is_some_and(|ms| ms > 0 && ms <= 15_000)
                }
                _ => {
                    self.width <= 8192
                        && self.height <= 8192
                        && u64::from(self.width) * u64::from(self.height) <= 32_000_000
                }
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct View {
    pub id: String,
    pub label: String,
    pub evidence: BTreeMap<Role, Media>,
    pub missing_evidence: BTreeMap<Role, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Revision {
    pub revision: u64,
    pub role: Role,
    pub view_id: Option<String>,
    pub reason: String,
    pub previous: Option<Media>,
    pub previous_missing: Option<String>,
    pub replacement: Media,
    key: String,
    fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Report {
    pub id: String,
    pub revision: u64,
    pub created_unix: u64,
    pub archived: bool,
    pub draft: bool,
    pub name: String,
    pub summary: String,
    pub category: Category,
    pub unity_project_path: Option<PathBuf>,
    pub checks: Vec<String>,
    pub task_ids: Vec<String>,
    pub evidence: BTreeMap<Role, Media>,
    pub missing_evidence: BTreeMap<Role, String>,
    pub video_views: Vec<View>,
    pub history: Vec<Revision>,
    publish_key: Option<String>,
    publish_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft_origin: Option<DraftOrigin>,
}

impl Report {
    fn artifacts(&self) -> Vec<Artifact> {
        self.evidence
            .iter()
            .map(|(role, media)| Artifact {
                role: *role,
                view_id: None,
                media: media.clone(),
            })
            .chain(self.video_views.iter().flat_map(|view| {
                view.evidence.iter().map(|(role, media)| Artifact {
                    role: *role,
                    view_id: Some(view.id.clone()),
                    media: media.clone(),
                })
            }))
            .collect()
    }
    fn all_media(&self) -> impl Iterator<Item = &Media> {
        self.evidence
            .values()
            .chain(
                self.video_views
                    .iter()
                    .flat_map(|view| view.evidence.values()),
            )
            .chain(
                self.history
                    .iter()
                    .flat_map(|rev| rev.previous.iter().chain(Some(&rev.replacement))),
            )
    }
    pub fn video_pair(&self, view_index: Option<usize>) -> (Option<&Media>, Option<&Media>) {
        if let Some(view) = view_index.and_then(|idx| self.video_views.get(idx)) {
            return (
                view.evidence.get(&Role::BeforeVideo),
                view.evidence.get(&Role::AfterVideo),
            );
        }
        let after = self.evidence.get(&Role::AfterVideo).or_else(|| {
            (!self.missing_evidence.contains_key(&Role::AfterVideo))
                .then(|| self.evidence.get(&Role::Video))
                .flatten()
        });
        (self.evidence.get(&Role::BeforeVideo), after)
    }
    fn validate(&self) -> Result<()> {
        if !self
            .id
            .strip_prefix("unity-")
            .is_some_and(|x| x.len() == 24 && x.bytes().all(|b| b.is_ascii_hexdigit()))
            || self.revision < 1
            || !visible(&self.name, 1, 240, false)
            || !visible(&self.summary, if self.draft { 0 } else { 1 }, 4000, true)
            || self
                .unity_project_path
                .as_ref()
                .is_some_and(|p| !p.is_absolute())
            || self.history.len() > 256
            || self.video_views.len() > 8
            || self.publish_key.is_some() != self.publish_fingerprint.is_some()
            || self.draft_origin.as_ref().is_some_and(|origin| {
                self.publish_key.is_some()
                    || !visible(&origin.key, 8, 160, false)
                    || !valid_hash(&origin.fingerprint)
            })
            || self
                .publish_key
                .as_ref()
                .is_some_and(|key| !visible(key, 8, 160, false))
            || self
                .publish_fingerprint
                .as_ref()
                .is_some_and(|hash| !valid_hash(hash))
        {
            return Err("Invalid Unity report metadata.".into());
        }
        checks(&self.checks)?;
        task_shape(&self.task_ids)?;
        check_slots(&self.evidence, &self.missing_evidence)?;
        let top_slot =
            |role| self.evidence.contains_key(&role) || self.missing_evidence.contains_key(&role);
        let paired = Role::VIDEO_PAIR.into_iter().any(top_slot);
        if (top_slot(Role::Video) && paired)
            || (!self.video_views.is_empty() && (top_slot(Role::Video) || paired))
        {
            return Err("Do not mix legacy top-level video, paired video and named views.".into());
        }
        let mut ids = BTreeSet::new();
        for view in &self.video_views {
            if !slug(&view.id)
                || !ids.insert(&view.id)
                || !visible(&view.label, 1, 80, false)
                || view.evidence.is_empty()
                || view
                    .evidence
                    .keys()
                    .chain(view.missing_evidence.keys())
                    .any(|x| !Role::VIDEO_PAIR.contains(x))
            {
                return Err("Invalid Unity video view.".into());
            }
            check_slots(&view.evidence, &view.missing_evidence)?;
            for role in Role::VIDEO_PAIR {
                if !view.evidence.contains_key(&role) && !view.missing_evidence.contains_key(&role)
                {
                    return Err("Video view has an unspecified side.".into());
                }
            }
        }
        let mut replacement_keys = BTreeSet::new();
        let mut last_revision = 0;
        for rev in &self.history {
            if rev.revision <= last_revision
                || rev.revision > self.revision
                || !visible(&rev.reason, 1, 2000, true)
                || !visible(&rev.key, 8, 160, false)
                || !valid_hash(&rev.fingerprint)
                || !replacement_keys.insert(&rev.key)
                || !role_media(rev.role, &rev.replacement)
                || rev
                    .previous
                    .as_ref()
                    .is_some_and(|m| !role_media(rev.role, m))
                || rev
                    .previous_missing
                    .as_ref()
                    .is_some_and(|reason| !visible(reason, 1, 2000, true))
                || (rev.previous.is_some() && rev.previous_missing.is_some())
                || rev
                    .view_id
                    .as_ref()
                    .is_some_and(|id| !Role::VIDEO_PAIR.contains(&rev.role) || !ids.contains(id))
            {
                return Err("Invalid Unity evidence history.".into());
            }
            last_revision = rev.revision;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Artifact {
    pub role: Role,
    pub view_id: Option<String>,
    pub media: Media,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Receipt {
    pub report: Report,
    pub artifacts: Vec<Artifact>,
    pub replayed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    format: u32,
    pub reports: Vec<Report>,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            format: 1,
            reports: Vec::new(),
        }
    }
}

impl Book {
    pub fn open(root: &Path) -> Result<Self> {
        let path = root.join(INDEX);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("Open Unity reports: {e}")),
            Ok(_) => {
                let b: Book = read_json(&path, MAX_INDEX)?;
                if b.format != 1 || b.reports.len() > MAX_REPORTS {
                    return Err("Unsupported Unity report catalog.".into());
                }
                let mut ids = BTreeSet::new();
                let mut keys = BTreeSet::new();
                let mut draft_keys = BTreeSet::new();
                for report in &b.reports {
                    report.validate()?;
                    if !ids.insert(&report.id)
                        || report
                            .draft_origin
                            .as_ref()
                            .is_some_and(|origin| !draft_keys.insert(&origin.key))
                        || report
                            .publish_key
                            .as_ref()
                            .is_some_and(|key| !keys.insert(key))
                    {
                        return Err("Duplicate Unity report IDs or keys.".into());
                    }
                }
                Ok(b)
            }
        }
    }
    pub fn get(&self, id: &str) -> Option<&Report> {
        self.reports.iter().find(|r| r.id == id)
    }
    pub fn backup_files(root: &Path) -> Result<Vec<PathBuf>> {
        let book = Self::open(root)?;
        if !root.join(INDEX).exists() {
            return Ok(Vec::new());
        }
        let mut paths = BTreeSet::from([PathBuf::from(INDEX)]);
        if root.join(MEDIA).exists() {
            safe_dir(&root.join(MEDIA))?;
        }
        for media in book.reports.iter().flat_map(Report::all_media) {
            let path = media.relative_path();
            let source = root.join(&path);
            if file_len(&source, media.bytes)? != media.bytes {
                return Err("Unity report evidence has changed.".into());
            }
            paths.insert(path);
        }
        Ok(paths.into_iter().collect())
    }

    fn save(&self, root: &Path) -> Result<()> {
        if self.reports.len() > MAX_REPORTS {
            return Err("Unity report count limit reached.".into());
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(err)?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Unity report catalog is too large.".into());
        }
        atomic_write(root, &root.join(INDEX), &bytes)
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn visible(s: &str, min: usize, max: usize, multiline: bool) -> bool {
    let n = s.trim().chars().count();
    n >= min
        && s.chars().count() <= max
        && s.chars()
            .all(|c| !c.is_control() || (multiline && matches!(c, '\n' | '\r' | '\t')))
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn slug(s: &str) -> bool {
    let chars = s.as_bytes();
    !chars.is_empty()
        && chars.len() <= 48
        && chars.first() != Some(&b'-')
        && chars.last() != Some(&b'-')
        && chars
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}
fn checks(items: &[String]) -> Result<()> {
    if items.len() > 120 || items.iter().any(|s| !visible(s, 1, 500, false)) {
        return Err("Use up to 120 nonempty checks of 500 characters each.".into());
    }
    Ok(())
}
fn task_shape(tasks: &[String]) -> Result<()> {
    let unique = tasks.iter().collect::<BTreeSet<_>>();
    if tasks.len() > 500
        || unique.len() != tasks.len()
        || tasks.iter().any(|s| !visible(s, 1, 120, false))
    {
        return Err("Report must link unique, valid task IDs.".into());
    }
    Ok(())
}
fn validate_tasks(tasks: &[String], allowed: &[String]) -> Result<()> {
    task_shape(tasks)?;
    if tasks.iter().any(|id| !allowed.contains(id)) {
        return Err("A linked task is not in this project.".into());
    }
    Ok(())
}
fn role_media(role: Role, media: &Media) -> bool {
    media.valid()
        && if role.video() {
            media.extension == "mp4"
        } else if role == Role::Gif {
            media.extension == "gif"
                && media.frame_count.is_some_and(|n| n >= 2)
                && media.duration_ms.is_some_and(|ms| ms > 0)
        } else {
            media.extension != "mp4"
        }
}
fn check_slots(evidence: &BTreeMap<Role, Media>, missing: &BTreeMap<Role, String>) -> Result<()> {
    if evidence
        .iter()
        .any(|(role, media)| !role_media(*role, media) || missing.contains_key(role))
        || missing.values().any(|s| !visible(s, 1, 2000, true))
    {
        return Err("A role needs valid evidence or a missing reason, never both.".into());
    }
    Ok(())
}
fn requested_slots(
    evidence: &BTreeMap<Role, PathBuf>,
    missing: &BTreeMap<Role, String>,
) -> Result<()> {
    if evidence
        .iter()
        .any(|(role, path)| path.as_os_str().is_empty() || missing.contains_key(role))
        || missing.values().any(|s| !visible(s, 1, 2000, true))
    {
        return Err("A role needs a file or a missing reason, never both.".into());
    }
    Ok(())
}
fn exact_roles(request: &Publish) -> Result<()> {
    requested_slots(&request.evidence, &request.missing_evidence)?;
    let any = |r| request.evidence.contains_key(&r) || request.missing_evidence.contains_key(&r);
    if let Some(views) = &request.video_views {
        if !(1..=8).contains(&views.len())
            || [Role::Video, Role::BeforeVideo, Role::AfterVideo]
                .into_iter()
                .any(any)
        {
            return Err("Use 1–8 camera views, without top-level video roles.".into());
        }
        let mut ids = BTreeSet::new();
        for view in views {
            requested_slots(&view.evidence, &view.missing_evidence)?;
            if !slug(&view.id)
                || !ids.insert(&view.id)
                || !visible(&view.label, 1, 80, false)
                || view.evidence.is_empty()
                || view
                    .evidence
                    .keys()
                    .chain(view.missing_evidence.keys())
                    .any(|r| !Role::VIDEO_PAIR.contains(r))
                || Role::VIDEO_PAIR.into_iter().any(|r| {
                    !view.evidence.contains_key(&r) && !view.missing_evidence.contains_key(&r)
                })
            {
                return Err("Each camera view requires a unique slug, label, before/after slots and at least one MP4.".into());
            }
        }
    } else if any(Role::BeforeVideo) || any(Role::AfterVideo) {
        if any(Role::Video) || !Role::VIDEO_PAIR.into_iter().all(any) {
            return Err("Both video roles need a file or a missing reason; do not combine with legacy video.".into());
        }
    } else {
        for r in [
            Role::Before,
            Role::After,
            if any(Role::Video) {
                Role::Video
            } else {
                Role::Gif
            },
        ] {
            if !any(r) {
                return Err(format!("{} needs a file or a missing reason.", r.label()));
            }
        }
    }
    Ok(())
}

fn is_plain(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    true
}
fn safe_dir(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path).map_err(err)?;
    if !m.is_dir() || !is_plain(&m) {
        return Err("Unsafe Unity report directory.".into());
    }
    Ok(())
}
fn file_len(path: &Path, max: u64) -> Result<u64> {
    let m = fs::symlink_metadata(path).map_err(err)?;
    if !m.is_file() || !is_plain(&m) || m.len() == 0 || m.len() > max {
        return Err("Missing, oversized or unsafe Unity report file.".into());
    }
    Ok(m.len())
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path, max: u64) -> Result<T> {
    file_len(path, max)?;
    let mut buffer = Vec::new();
    File::open(path)
        .map_err(err)?
        .take(max + 1)
        .read_to_end(&mut buffer)
        .map_err(err)?;
    if buffer.len() as u64 > max {
        return Err("Unity report JSON is too large.".into());
    }
    serde_json::from_slice(&buffer).map_err(err)
}
fn atomic_write(root: &Path, dest: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(root).map_err(err)?;
    tmp.write_all(bytes).map_err(err)?;
    tmp.as_file().sync_all().map_err(err)?;
    tmp.persist(dest).map_err(err)?;
    sync_dir(root);
    Ok(())
}
fn sync_dir(path: &Path) {
    #[cfg(unix)]
    if let Ok(file) = File::open(path) {
        let _ = file.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}
fn lock(root: &Path) -> Result<File> {
    safe_dir(root)?;
    let path = root.join(".unity-reports.lock");
    if let Ok(m) = fs::symlink_metadata(&path) {
        if !m.is_file() || !is_plain(&m) {
            return Err("Unsafe Unity report lock.".into());
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(err)?;
    file.try_lock()
        .map_err(|_| "Unity reports are busy in another process.".to_owned())?;
    Ok(file)
}
fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn fingerprint(v: &impl Serialize) -> Result<String> {
    Ok(hash(&serde_json::to_vec(v).map_err(err)?))
}
fn project_path(p: &Path) -> Result<PathBuf> {
    if !p.is_absolute() {
        return Err("Use an existing absolute Unity project path.".into());
    }
    let normalized = p
        .canonicalize()
        .map_err(|_| "Unity project folder does not exist.")?;
    if !normalized.is_dir() {
        return Err("Unity project path must be a directory.".into());
    }
    Ok(normalized)
}
fn native_project_id(root: &Path) -> Result<String> {
    let value: serde_json::Value = read_json(&root.join("aetherflow-project.json"), 256 * 1024)?;
    value
        .get("id")
        .and_then(|value| value.as_str())
        .map(str::to_owned)
        .ok_or_else(|| "Missing native project ID.".into())
}

fn tool(name: &str) -> PathBuf {
    let env_name = name.to_ascii_uppercase();
    for prefix in ["AETHERFLOW", "ATELIER"] {
        if let Some(path) = std::env::var_os(format!("{prefix}_{env_name}_PATH")).map(PathBuf::from)
        {
            if path.is_absolute() && path.is_file() {
                return path;
            }
        }
        if name == "ffprobe" {
            if let Some(path) = std::env::var_os(format!("{prefix}_FFMPEG_PATH")).map(PathBuf::from)
            {
                if let Some(dir) = path.parent().filter(|_| path.is_absolute()) {
                    let neighbor = dir.join(if cfg!(windows) {
                        "ffprobe.exe"
                    } else {
                        "ffprobe"
                    });
                    if neighbor.is_file() {
                        return neighbor;
                    }
                }
            }
        }
    }
    PathBuf::from(name)
}

fn run(name: &str, args: &[&std::ffi::OsStr], seconds: u64) -> Result<Vec<u8>> {
    let mut command = Command::new(tool(name));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let stdout = NamedTempFile::new().map_err(err)?;
    let stderr = NamedTempFile::new().map_err(err)?;
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(stdout.reopen().map_err(err)?)
        .stderr(stderr.reopen().map_err(err)?)
        .spawn()
        .map_err(|e| {
            format!(
                "Cannot start {name}: {e}. Install FFmpeg tools or configure AETHERFLOW_{}_PATH.",
                name.to_ascii_uppercase()
            )
        })?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(err)? {
            if !status.success() {
                let mut reason = Vec::new();
                let _ = stderr
                    .reopen()
                    .map(|f| f.take(1200).read_to_end(&mut reason));
                return Err(format!(
                    "{name} rejected the media: {}",
                    String::from_utf8_lossy(&reason).trim()
                ));
            }
            break;
        }
        if start.elapsed() >= Duration::from_secs(seconds) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{name} timed out validating or decoding evidence."));
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    let mut fault = Vec::new();
    stderr
        .reopen()
        .map_err(err)?
        .take(1200)
        .read_to_end(&mut fault)
        .map_err(err)?;
    if !fault.is_empty() {
        return Err(format!(
            "{name} reported damaged media: {}",
            String::from_utf8_lossy(&fault).trim()
        ));
    }
    let mut data = Vec::new();
    stdout
        .reopen()
        .map_err(err)?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut data)
        .map_err(err)?;
    if data.len() > 1024 * 1024 {
        return Err(format!("{name} produced excessive metadata."));
    }
    Ok(data)
}

fn ffprobe(path: &Path, extension: &str) -> Result<serde_json::Value> {
    use std::ffi::OsStr;
    let format: &[&str] = match extension {
        "mp4" => &["-f", "mov", "-enable_drefs", "0", "-use_absolute_path", "0"],
        "gif" => &["-f", "gif"],
        "webp" => &["-f", "webp_pipe"],
        _ => return Err("Unsupported evidence probe format.".into()),
    };
    let args: Vec<_> = [
        "-v","error","-threads","1","-protocol_whitelist","file","-count_frames",
        "-select_streams","v:0","-show_entries",
        "stream=codec_name,pix_fmt,width,height,avg_frame_rate,nb_read_frames,duration:format=format_name,duration",
        "-of","json",
    ].iter().chain(format).chain(["-i"].iter()).map(OsStr::new).chain(std::iter::once(path.as_os_str())).collect();
    serde_json::from_slice(&run("ffprobe", &args, 15)?).map_err(err)
}
fn whole(v: &serde_json::Value) -> Option<u32> {
    v.as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .or_else(|| v.as_str()?.parse().ok())
}
fn number(v: &serde_json::Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|x| x.is_finite())
}
fn rate(v: &serde_json::Value) -> Option<f64> {
    if let Some((a, b)) = v.as_str()?.split_once('/') {
        let n: f64 = a.parse().ok()?;
        let d: f64 = b.parse().ok()?;
        return (d > 0. && n.is_finite() && d.is_finite()).then_some(n / d);
    }
    number(v)
}
fn probe_facts(path: &Path, extension: &str) -> Result<(u32, u32, Option<u32>, Option<u32>)> {
    let probe = ffprobe(path, extension)?;
    let stream = probe["streams"]
        .as_array()
        .and_then(|a| a.first())
        .ok_or("No video or image stream.")?;
    let width = whole(&stream["width"]).ok_or("No decoded width.")?;
    let height = whole(&stream["height"]).ok_or("No decoded height.")?;
    let frames = whole(&stream["nb_read_frames"]);
    let duration = number(&stream["duration"])
        .filter(|n| *n > 0.)
        .or_else(|| number(&probe["format"]["duration"]).filter(|n| *n > 0.));
    if extension == "mp4" {
        if !probe["format"]["format_name"]
            .as_str()
            .is_some_and(|s| s.split(',').any(|x| x == "mp4"))
            || stream["codec_name"] != "h264"
            || stream["pix_fmt"] != "yuv420p"
            || !rate(&stream["avg_frame_rate"]).is_some_and(|n| n > 0. && n <= 30.)
            || !duration.is_some_and(|n| n <= 15.)
        {
            return Err("Use an H.264/yuv420p MP4 of up to 30 FPS and 15 seconds.".into());
        }
    } else {
        let expected = match extension {
            "gif" => "gif",
            "webp" => "webp",
            _ => return Err("Unsupported probed image.".into()),
        };
        if stream["codec_name"] != expected || !frames.is_some_and(|n| n >= 1) {
            return Err("Evidence did not contain a valid decoded image.".into());
        }
    }
    let duration_ms = duration
        .filter(|v| *v <= f64::from(u32::MAX) / 1000.)
        .map(|v| (v * 1000.).round() as u32);
    Ok((width, height, frames, duration_ms))
}
fn image_facts(path: &Path, extension: &str) -> Result<(u32, u32, Option<u32>, Option<u32>)> {
    let mut reader = image::ImageReader::open(path)
        .map_err(err)?
        .with_guessed_format()
        .map_err(err)?;
    let expected = if extension == "png" {
        image::ImageFormat::Png
    } else {
        image::ImageFormat::Jpeg
    };
    if reader.format() != Some(expected) {
        return Err("Image extension does not match the file bytes.".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let dimensions = reader.into_dimensions().map_err(err)?;
    if u64::from(dimensions.0) * u64::from(dimensions.1) > 32_000_000 {
        return Err("Image exceeds the decoded pixel budget.".into());
    }
    let mut reader = image::ImageReader::with_format(
        io::BufReader::new(File::open(path).map_err(err)?),
        expected,
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(err)?;
    Ok((dimensions.0, dimensions.1, None, None))
}

struct Staged {
    tmp: NamedTempFile,
    media: Media,
}
fn media_dir(root: &Path) -> Result<PathBuf> {
    safe_dir(root)?;
    let dir = root.join(MEDIA);
    match fs::create_dir(&dir) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(err(e)),
    }
    safe_dir(&dir)?;
    Ok(dir)
}
fn stage(root: &Path, role: Role, path: &Path) -> Result<Staged> {
    if !path.is_absolute() {
        return Err(format!(
            "{} evidence needs an absolute local path.",
            role.label()
        ));
    }
    let p = path
        .canonicalize()
        .map_err(|_| format!("{} evidence was not found.", role.label()))?;
    let max = if role.video() { MAX_VIDEO } else { MAX_IMAGE };
    let size = file_len(&p, max)?;
    stage_file(root, role, &p, File::open(&p).map_err(err)?, max, size)
}

fn stage_file(
    root: &Path,
    role: Role,
    name: &Path,
    source: File,
    max: u64,
    size: u64,
) -> Result<Staged> {
    let mut extension = name
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extension == "jpeg" {
        extension = "jpg".into();
    }
    let allowed = if role.video() {
        extension == "mp4"
    } else if role == Role::Gif {
        extension == "gif"
    } else {
        matches!(extension.as_str(), "png" | "jpg" | "gif" | "webp")
    };
    if !allowed {
        return Err(format!(
            "Unsupported file extension for {} evidence.",
            role.label()
        ));
    }
    let dir = media_dir(root)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".staging-")
        .suffix(&format!(".{extension}"))
        .tempfile_in(&dir)
        .map_err(err)?;
    let mut source = source.take(max + 1);
    let mut buf = vec![0u8; 128 * 1024];
    let mut digest = Sha256::new();
    let mut total = 0u64;
    loop {
        let n = source.read(&mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > max {
            return Err("Unity evidence exceeded its size limit.".into());
        }
        tmp.write_all(&buf[..n]).map_err(err)?;
        digest.update(&buf[..n]);
    }
    if total != size {
        return Err("Unity evidence was modified during copy.".into());
    }
    tmp.as_file().sync_all().map_err(err)?;
    let facts = if matches!(extension.as_str(), "png" | "jpg") {
        image_facts(tmp.path(), &extension)?
    } else {
        probe_facts(tmp.path(), &extension)?
    };
    let mut name: String = name
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    if name.trim().is_empty() {
        name = format!("evidence.{extension}");
    }
    let media = Media {
        sha256: format!("{:x}", digest.finalize()),
        name,
        extension,
        bytes: total,
        width: facts.0,
        height: facts.1,
        frame_count: facts.2,
        duration_ms: facts.3,
    };
    if !role_media(role, &media) {
        return Err(
            "Evidence violates the size, dimensions, frames or duration limits for its role."
                .into(),
        );
    }
    Ok(Staged { tmp, media })
}

fn verify_file(path: &Path, media: &Media) -> Result<()> {
    if file_len(path, media.bytes)? != media.bytes {
        return Err("Evidence size differs from the stored report.".into());
    }
    let mut f = File::open(path).map_err(err)?.take(media.bytes + 1);
    let mut d = Sha256::new();
    let size = io::copy(&mut f, &mut d).map_err(err)?;
    if size != media.bytes || format!("{:x}", d.finalize()) != media.sha256 {
        return Err("Evidence checksum differs from the stored report.".into());
    }
    Ok(())
}
fn install(root: &Path, item: Staged) -> Result<Option<PathBuf>> {
    let path = root.join(item.media.relative_path());
    if fs::symlink_metadata(&path).is_ok() {
        verify_file(&path, &item.media)?;
        return Ok(None);
    }
    item.tmp.persist_noclobber(&path).map_err(err)?;
    Ok(Some(path))
}
fn install_and_save(root: &Path, book: &Book, staged: Vec<Staged>) -> Result<()> {
    let mut created = Vec::new();
    let result = (|| {
        for item in staged {
            if let Some(path) = install(root, item)? {
                created.push(path);
            }
        }
        if !created.is_empty() {
            sync_dir(&root.join(MEDIA));
        }
        book.save(root)
    })();
    if result.is_err() {
        for path in created {
            let _ = fs::remove_file(path);
        }
    }
    result
}

fn receipt(report: Report, replayed: bool) -> Receipt {
    let artifacts = report.artifacts();
    Receipt {
        report,
        artifacts,
        replayed,
    }
}
fn manual_report(name: String) -> Report {
    let created_unix = now();
    let entropy = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = format!(
        "unity-{}",
        &hash(format!("{}:{entropy}:{name}", std::process::id()).as_bytes())[..24]
    );
    Report {
        id,
        revision: 1,
        created_unix,
        archived: false,
        draft: true,
        name,
        summary: String::new(),
        category: Category::General,
        unity_project_path: None,
        checks: Vec::new(),
        task_ids: Vec::new(),
        evidence: BTreeMap::new(),
        missing_evidence: BTreeMap::new(),
        video_views: Vec::new(),
        history: Vec::new(),
        publish_key: None,
        publish_fingerprint: None,
        draft_origin: None,
    }
}

pub fn publish(root: &Path, mut request: Publish, allowed_task_ids: &[String]) -> Result<Receipt> {
    if !visible(&request.name, 1, 240, false)
        || !visible(&request.summary, 1, 4000, true)
        || !visible(&request.idempotency_key, 8, 160, false)
    {
        return Err("Use a report name, summary and a valid idempotency key.".into());
    }
    let id = native_project_id(root)?;
    if request
        .project_id
        .as_ref()
        .is_some_and(|requested| *requested != id)
    {
        return Err("Unity report project differs from the selected project.".into());
    }
    request.unity_project_path = project_path(&request.unity_project_path)?;
    checks(&request.checks)?;
    validate_tasks(&request.task_ids, allowed_task_ids)?;
    exact_roles(&request)?;
    let mut report = manual_report(request.name.trim().into());
    report.summary = request.summary.trim().into();
    report.category = request.category;
    report.unity_project_path = Some(request.unity_project_path);
    report.checks = request.checks;
    report.task_ids = request.task_ids;
    report.missing_evidence = request.missing_evidence;
    report.draft = false;
    let mut staged = Vec::new();
    for (role, path) in request.evidence {
        let item = stage(root, role, &path)?;
        report.evidence.insert(role, item.media.clone());
        staged.push(item);
    }
    for view in request.video_views.unwrap_or_default() {
        let mut attached = View {
            id: view.id,
            label: view.label,
            evidence: BTreeMap::new(),
            missing_evidence: view.missing_evidence,
        };
        for (role, path) in view.evidence {
            let item = stage(root, role, &path)?;
            attached.evidence.insert(role, item.media.clone());
            staged.push(item);
        }
        report.video_views.push(attached);
    }
    let fingerprint = fingerprint(&(
        &report.name,
        &report.summary,
        &report.unity_project_path,
        &report.category,
        &report.checks,
        &report.task_ids,
        report
            .evidence
            .iter()
            .map(|(r, m)| (*r, &m.sha256))
            .collect::<Vec<_>>(),
        &report.missing_evidence,
        report
            .video_views
            .iter()
            .map(|v| {
                (
                    &v.id,
                    &v.label,
                    v.evidence
                        .iter()
                        .map(|(r, m)| (*r, &m.sha256))
                        .collect::<Vec<_>>(),
                    &v.missing_evidence,
                )
            })
            .collect::<Vec<_>>(),
    ))?;
    let _locked = lock(root)?;
    let mut book = Book::open(root)?;
    if let Some(previous) = book
        .reports
        .iter()
        .find(|r| r.publish_key.as_ref() == Some(&request.idempotency_key))
    {
        if previous.publish_fingerprint.as_deref() != Some(&fingerprint) {
            return Err("This publish key was already used with different content.".into());
        }
        return Ok(receipt(previous.clone(), true));
    }
    report.id = format!(
        "unity-{}",
        &hash(format!("{id}:{}", request.idempotency_key).as_bytes())[..24]
    );
    report.publish_key = Some(request.idempotency_key);
    report.publish_fingerprint = Some(fingerprint);
    report.validate()?;
    book.reports.insert(0, report.clone());
    install_and_save(root, &book, staged)?;
    Ok(receipt(report, false))
}

/// Load a local report request and resolve media relative to its containing
/// directory, as in the old helper. This is not a workspace database import.
pub fn read_manifest(path: &Path) -> Result<Publish> {
    let path = path.canonicalize().map_err(err)?;
    let mut request: Publish = read_json(&path, 1024 * 1024)?;
    let base = path
        .parent()
        .ok_or("Manifest must be inside a directory.")?;
    for p in request.evidence.values_mut().chain(
        request
            .video_views
            .iter_mut()
            .flatten()
            .flat_map(|v| v.evidence.values_mut()),
    ) {
        if !p.is_absolute() {
            *p = base.join(&*p);
        }
    }
    Ok(request)
}

pub fn replace(root: &Path, request: Replacement) -> Result<Receipt> {
    if !visible(&request.reason, 1, 2000, true) || !visible(&request.idempotency_key, 8, 160, false)
    {
        return Err("Evidence replacement needs a reason and a valid key.".into());
    }
    let item = stage(root, request.role, &request.path)?;
    let fp = fingerprint(&(
        &request.id,
        request.expected_revision,
        request.role,
        &request.view_id,
        &item.media.sha256,
        request.reason.trim(),
    ))?;
    let _locked = lock(root)?;
    let mut book = Book::open(root)?;
    let report = book
        .reports
        .iter_mut()
        .find(|r| r.id == request.id)
        .ok_or("Unity report not found.")?;
    if let Some(previous) = report
        .history
        .iter()
        .find(|r| r.key == request.idempotency_key)
    {
        if previous.fingerprint != fp {
            return Err("This replacement key was already used with different evidence.".into());
        }
        return Ok(Receipt {
            report: report.clone(),
            artifacts: vec![Artifact {
                role: request.role,
                view_id: request.view_id,
                media: previous.replacement.clone(),
            }],
            replayed: true,
        });
    }
    if report.revision != request.expected_revision {
        return Err("Unity report revision changed; reopen before replacing evidence.".into());
    }
    if report.history.len() >= 256 {
        return Err("Unity evidence history limit reached.".into());
    }
    let (evidence, missing) = if let Some(id) = &request.view_id {
        if !Role::VIDEO_PAIR.contains(&request.role) {
            return Err("Named views only contain before/after video.".into());
        }
        let v = report
            .video_views
            .iter_mut()
            .find(|v| &v.id == id)
            .ok_or("Unity video view not found.")?;
        (&mut v.evidence, &mut v.missing_evidence)
    } else {
        if (request.role.video() && !report.video_views.is_empty())
            || (request.role == Role::Video
                && Role::VIDEO_PAIR.iter().any(|r| {
                    report.evidence.contains_key(r) || report.missing_evidence.contains_key(r)
                }))
            || (Role::VIDEO_PAIR.contains(&request.role)
                && (report.evidence.contains_key(&Role::Video)
                    || report.missing_evidence.contains_key(&Role::Video)))
        {
            return Err("Do not mix legacy top-level video, paired video and named views.".into());
        }
        (&mut report.evidence, &mut report.missing_evidence)
    };
    let previous = evidence.insert(request.role, item.media.clone());
    let previous_missing = missing.remove(&request.role);
    report.revision = report
        .revision
        .checked_add(1)
        .ok_or("Unity report revision overflow.")?;
    report.history.push(Revision {
        revision: report.revision,
        role: request.role,
        view_id: request.view_id.clone(),
        reason: request.reason.trim().to_owned(),
        previous,
        previous_missing,
        replacement: item.media.clone(),
        key: request.idempotency_key,
        fingerprint: fp,
    });
    report.validate()?;
    let result = Receipt {
        report: report.clone(),
        artifacts: vec![Artifact {
            role: request.role,
            view_id: request.view_id,
            media: item.media.clone(),
        }],
        replayed: false,
    };
    install_and_save(root, &book, vec![item])?;
    Ok(result)
}

pub enum Edit {
    Name(String),
    Summary(String),
    Category(Category),
    ProjectPath(PathBuf),
    Checks(Vec<String>),
    Tasks(Vec<String>),
    Missing(Role, String),
    Archive(bool),
    Record,
}

pub fn create_draft(root: &Path, name: String) -> Result<Report> {
    let _locked = lock(root)?;
    let mut book = Book::open(root)?;
    let report = manual_report(name.trim().into());
    report.validate()?;
    book.reports.insert(0, report.clone());
    book.save(root)?;
    Ok(report)
}

pub fn create_mcp_draft(root: &Path, request: DraftRequest, allowed: &[String]) -> Result<Receipt> {
    let id = native_project_id(root)?;
    if request
        .project_id
        .as_ref()
        .is_some_and(|expected| *expected != id)
    {
        return Err("The requested project does not match this session.".into());
    }
    let mut report = manual_report(request.name.trim().to_owned());
    report.summary = request.summary.trim().to_owned();
    report.category = request.category;
    report.checks = request.checks;
    report.task_ids = request.task_ids;
    validate_tasks(&report.task_ids, allowed)?;
    if let Some(key) = request.idempotency_key {
        if !visible(&key, 8, 160, false) {
            return Err("Use a draft creation key of 8 to 160 characters.".into());
        }
        let fingerprint = fingerprint(&(
            &report.name,
            &report.summary,
            report.category,
            &report.checks,
            &report.task_ids,
        ))?;
        report.id = format!(
            "unity-{}",
            &hash(format!("draft:{id}:{key}").as_bytes())[..24]
        );
        report.draft_origin = Some(DraftOrigin { key, fingerprint });
    }
    report.validate()?;
    let _locked = lock(root)?;
    let mut book = Book::open(root)?;
    if let Some(previous) = book.get(&report.id) {
        if report.draft_origin.is_none() || previous.draft_origin != report.draft_origin {
            return Err("This draft creation key was already used with different content.".into());
        }
        return Ok(receipt(previous.clone(), true));
    }
    book.reports.insert(0, report.clone());
    book.save(root)?;
    Ok(receipt(report, false))
}

const INBOX: &str = "unity-evidence-inbox";

fn inbox_basename(name: &str, role: Role) -> Result<&Path> {
    let path = Path::new(name);
    let extension = path
        .extension()
        .and_then(|part| part.to_str())
        .unwrap_or_default();
    let separate = !name.contains(['/', '\\', ':'])
        && !name.ends_with(['.', ' '])
        && matches!(
            path.components().next(),
            Some(std::path::Component::Normal(_))
        );
    if !visible(name, 1, 200, false) || !separate {
        return Err(
            "Use a plain file name directly in this project's unity-evidence-inbox.".into(),
        );
    }
    let expected = match role {
        Role::Before | Role::After => "png",
        Role::BeforeVideo | Role::AfterVideo => "mp4",
        _ => return Err("Draft attach supports before/after PNG and MP4 slots.".into()),
    };
    if !extension.eq_ignore_ascii_case(expected) {
        return Err(format!(
            "{} evidence needs a .{expected} file.",
            role.label()
        ));
    }
    Ok(path)
}

#[cfg(unix)]
fn open_inbox(root: &Path, name: &Path) -> Result<File> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        },
    };
    fn child(parent: &File, name: &Path, flags: i32) -> Result<File> {
        let c = CString::new(name.as_os_str().as_bytes()).map_err(err)?;
        // Both components are fixed or a validated basename. Never follow a symlink.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | flags,
            )
        };
        if fd < 0 {
            return Err("Evidence inbox or file is unavailable or unsafe.".into());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }
    let parent = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)
        .map_err(err)?;
    let inbox = child(&parent, Path::new(INBOX), libc::O_DIRECTORY)?;
    child(&inbox, name, libc::O_NONBLOCK)
}

#[cfg(windows)]
fn open_inbox(root: &Path, name: &Path) -> Result<File> {
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    let inbox = root.join(INBOX);
    safe_dir(&inbox)?;
    let requested = inbox.join(name);
    // Inspect the opened handle before reading, even if a directory was swapped.
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(0x0020_0000)
        .open(&requested)
        .map_err(err)?; // FILE_FLAG_OPEN_REPARSE_POINT
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFinalPathNameByHandleW(
            file: std::os::windows::io::RawHandle,
            path: *mut u16,
            len: u32,
            flags: u32,
        ) -> u32;
    }
    let mut buffer = vec![0u16; 32768];
    let len = unsafe {
        GetFinalPathNameByHandleW(
            f.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    } as usize;
    if len == 0 || len >= buffer.len() {
        return Err("Cannot verify the opened evidence file.".into());
    }
    let actual = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len]));
    if actual.parent() != Some(&inbox) || requested.canonicalize().ok().as_ref() != Some(&actual) {
        return Err("Evidence must be a regular file in this project's inbox.".into());
    }
    Ok(f)
}

pub fn attach_mcp_draft(root: &Path, request: DraftAttachment) -> Result<Receipt> {
    let id = native_project_id(root)?;
    if request
        .project_id
        .as_ref()
        .is_some_and(|expected| *expected != id)
    {
        return Err("The requested project does not match this session.".into());
    }
    if request.evidence.is_empty() || request.evidence.len() > 4 {
        return Err("Attach one to four explicit before/after PNG or MP4 slots.".into());
    }
    let _locked = lock(root)?;
    let mut book = Book::open(root)?;
    let report = book
        .reports
        .iter_mut()
        .find(|r| r.id == request.id)
        .ok_or("Unity report not found in this project.")?;
    if !report.draft || report.archived {
        return Err("New attachments are only accepted for unarchived drafts.".into());
    }
    if report.revision != request.expected_revision {
        return Err("Unity report revision changed; reopen before attaching evidence.".into());
    }
    for (role, name) in &request.evidence {
        inbox_basename(name, *role)?;
        if report.evidence.contains_key(role) || report.missing_evidence.contains_key(role) {
            return Err(
                "This slot is already set. Use evidence replacement for explicit edits.".into(),
            );
        }
        if role.video()
            && (!report.video_views.is_empty()
                || report.evidence.contains_key(&Role::Video)
                || report.missing_evidence.contains_key(&Role::Video))
        {
            return Err("Draft attachment cannot mix video layouts.".into());
        }
    }
    let mut staged = Vec::new();
    let mut artifacts = Vec::new();
    for (role, name) in request.evidence {
        let name = inbox_basename(&name, role)?;
        let file = open_inbox(root, name)?;
        let metadata = file.metadata().map_err(err)?;
        let max = if role.video() { MAX_VIDEO } else { MAX_IMAGE };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 {
                return Err("Stage a regular copy, not a hard link.".into());
            }
        }
        if !is_plain(&metadata)
            || !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > max
        {
            return Err("Evidence must be a regular, nonempty file within its size limit.".into());
        }
        let item = stage_file(root, role, name, file, max, metadata.len())?;
        report.evidence.insert(role, item.media.clone());
        artifacts.push(Artifact {
            role,
            view_id: None,
            media: item.media.clone(),
        });
        staged.push(item);
    }
    report.revision = report
        .revision
        .checked_add(1)
        .ok_or("Unity report revision overflow.")?;
    report.validate()?;
    let result = Receipt {
        report: report.clone(),
        artifacts,
        replayed: false,
    };
    install_and_save(root, &book, staged)?;
    Ok(result)
}

pub fn edit(root: &Path, id: &str, expected: u64, change: Edit) -> Result<Report> {
    let _locked = lock(root)?;
    let mut book = Book::open(root)?;
    let report = book
        .reports
        .iter_mut()
        .find(|r| r.id == id)
        .ok_or("Unity report not found.")?;
    if report.revision != expected {
        return Err("Unity report revision changed; reopen before editing.".into());
    }
    match change {
        Edit::Name(s) => report.name = s.trim().into(),
        Edit::Summary(s) => report.summary = s.trim().into(),
        Edit::Category(c) => report.category = c,
        Edit::ProjectPath(p) => report.unity_project_path = Some(project_path(&p)?),
        Edit::Checks(arr) => report.checks = arr,
        Edit::Tasks(ids) => report.task_ids = ids,
        Edit::Missing(role, reason) => {
            if report.evidence.contains_key(&role) {
                return Err("This role already has evidence.".into());
            }
            if role.video() && !report.video_views.is_empty() {
                return Err("Use the existing camera views for this report.".into());
            }
            report.missing_evidence.insert(role, reason.trim().into());
        }
        Edit::Archive(archived) => report.archived = archived,
        Edit::Record => {
            if report.unity_project_path.is_none() {
                return Err("Select the source Unity project folder.".into());
            }
            let slot = |role| {
                report.evidence.contains_key(&role) || report.missing_evidence.contains_key(&role)
            };
            if [Role::BeforeVideo, Role::AfterVideo].into_iter().any(slot)
                && ![Role::BeforeVideo, Role::AfterVideo].into_iter().all(slot)
            {
                return Err(
                    "Set a file or missing reason for both before/after video slots.".into(),
                );
            }
            report.draft = false;
        }
    }
    report.revision = report
        .revision
        .checked_add(1)
        .ok_or("Unity report revision overflow.")?;
    report.validate()?;
    let result = report.clone();
    book.save(root)?;
    Ok(result)
}

fn html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub fn export(root: &Path, id: &str, destination: &Path) -> Result<PathBuf> {
    if !destination.is_absolute() {
        return Err("Choose an existing absolute report export folder.".into());
    }
    safe_dir(destination)?;
    let book = Book::open(root)?;
    let r = book.get(id).ok_or("Unity report not found.")?;
    let output = tempfile::Builder::new()
        .prefix("Unity-Report-")
        .tempdir_in(destination)
        .map_err(err)?;
    fs::create_dir(output.path().join("evidence")).map_err(err)?;
    if r.all_media().next().is_some() {
        safe_dir(&root.join(MEDIA))?;
    }
    let mut copied = BTreeSet::new();
    for m in r.all_media() {
        let relative = m.relative_path();
        if copied.insert(relative.clone()) {
            let source = root.join(&relative);
            verify_file(&source, m)?;
            let target = output
                .path()
                .join("evidence")
                .join(relative.file_name().ok_or("Invalid media filename.")?);
            fs::copy(source, &target).map_err(err)?;
            verify_file(&target, m)?;
        }
    }
    let mut doc = format!(
        r#"<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>{name}</title><style>
body{{margin:3rem auto;padding:0 1.5rem;max-width:70rem;background:#111;color:#eee;font:16px system-ui}}
h1{{line-height:1.15}} .summary{{white-space:pre-wrap}} .grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(280px,1fr));gap:16px}}
article{{border:1px solid #444;padding:14px;min-width:0}} img,video{{display:block;width:100%;margin:12px 0;object-fit:contain;max-height:70vh}}
a{{color:#bfd4f9}} small{{color:#aaa}} code{{overflow-wrap:anywhere}}
</style><header><small>Unity Report · {category} · revision {revision} · {state}</small><h1>{name}</h1></header>
<p class="summary">{summary}</p>"#,
        name = html(&r.name),
        category = r.category.label(),
        revision = r.revision,
        state = if r.draft { "Draft" } else { "Recorded" },
        summary = html(&r.summary)
    );
    if let Some(path) = &r.unity_project_path {
        doc.push_str(&format!(
            "<p>Unity project: <code>{}</code></p>",
            html(&path.to_string_lossy())
        ));
    }
    if !r.checks.is_empty() {
        doc.push_str("<h2>Reported checks</h2><ul>");
        for check in &r.checks {
            doc.push_str(&format!("<li>{}</li>", html(check)));
        }
        doc.push_str("</ul>");
    }
    if !r.task_ids.is_empty() {
        doc.push_str("<h2>Linked tasks</h2><ul>");
        for id in &r.task_ids {
            doc.push_str(&format!("<li>{}</li>", html(id)));
        }
        doc.push_str("</ul>");
    }
    fn pane(
        doc: &mut String,
        role: Role,
        items: &BTreeMap<Role, Media>,
        missing: &BTreeMap<Role, String>,
    ) {
        doc.push_str(&format!("<article><h3>{}</h3>", role.label()));
        if let Some(f) = items.get(&role) {
            let path = format!("evidence/{}.{}", f.sha256, f.extension);
            if f.extension == "mp4" {
                doc.push_str(&format!(
                    r#"<video src="{path}" controls preload="metadata"></video>"#
                ));
            } else {
                doc.push_str(&format!(
                    r#"<img src="{path}" alt="{} evidence">"#,
                    role.label()
                ));
            }
            doc.push_str(&format!(
                r#"<a href="{path}" download>{}</a> <small>{} × {}</small>"#,
                html(&f.name),
                f.width,
                f.height
            ));
        } else {
            doc.push_str(&format!(
                "<p>{}</p>",
                html(
                    missing
                        .get(&role)
                        .map(String::as_str)
                        .unwrap_or("No evidence provided.")
                )
            ));
        }
        doc.push_str("</article>");
    }
    doc.push_str("<h2>Image comparison</h2><div class=\"grid\">");
    for role in Role::IMAGE_PAIR {
        pane(&mut doc, role, &r.evidence, &r.missing_evidence);
    }
    doc.push_str("</div>");
    if !r.video_views.is_empty() {
        for v in &r.video_views {
            doc.push_str(&format!("<h2>{}</h2><div class=\"grid\">", html(&v.label)));
            for role in Role::VIDEO_PAIR {
                pane(&mut doc, role, &v.evidence, &v.missing_evidence);
            }
            doc.push_str("</div>");
        }
    } else if Role::VIDEO_PAIR
        .into_iter()
        .any(|r0| r.evidence.contains_key(&r0) || r.missing_evidence.contains_key(&r0))
    {
        doc.push_str("<h2>Video comparison</h2><div class=\"grid\">");
        for role in Role::VIDEO_PAIR {
            pane(&mut doc, role, &r.evidence, &r.missing_evidence);
        }
        doc.push_str("</div>");
    }
    for role in [Role::Video, Role::Gif] {
        if r.evidence.contains_key(&role) || r.missing_evidence.contains_key(&role) {
            pane(&mut doc, role, &r.evidence, &r.missing_evidence);
        }
    }
    if !r.history.is_empty() {
        doc.push_str("<h2>Evidence history</h2><ol>");
        for rev in &r.history {
            doc.push_str(&format!(
                "<li>Revision {} · {}{}: {}",
                rev.revision,
                rev.role.label(),
                rev.view_id
                    .as_ref()
                    .map(|v| format!(" / {}", html(v)))
                    .unwrap_or_default(),
                html(&rev.reason)
            ));
            if let Some(p) = &rev.previous {
                doc.push_str(&format!(
                    r#" · <a href="evidence/{}.{}">previous {}</a>"#,
                    p.sha256,
                    p.extension,
                    html(&p.name)
                ));
            } else if let Some(reason) = &rev.previous_missing {
                doc.push_str(&format!(" · Previously missing: {}", html(reason)));
            }
            doc.push_str(&format!(
                r#" · <a href="evidence/{}.{}">replacement {}</a></li>"#,
                rev.replacement.sha256,
                rev.replacement.extension,
                html(&rev.replacement.name)
            ));
        }
        doc.push_str("</ol>");
    }
    atomic_write(
        output.path(),
        &output.path().join("report.html"),
        doc.as_bytes(),
    )?;
    sync_dir(output.path());
    Ok(output.keep().join("report.html"))
}

// FFmpeg extracts a low-bandwidth preview in a private temporary directory.
// Both sides are decoded at the same cadence and share one UI playhead.
pub const PREVIEW_FPS: u64 = 10;
pub struct Preview {
    _dir: TempDir,
    pub before: Vec<PathBuf>,
    pub after: Vec<PathBuf>,
}
pub fn preview(root: &Path, before: Option<Media>, after: Option<Media>) -> Result<Preview> {
    if before.is_none() && after.is_none() {
        return Err("No video evidence for this view.".into());
    }
    safe_dir(&root.join(MEDIA))?;
    let dir = tempfile::tempdir().map_err(err)?;
    fn side(root: &Path, out: &Path, label: &str, media: Option<Media>) -> Result<Vec<PathBuf>> {
        let Some(media) = media else {
            return Ok(Vec::new());
        };
        let path = root.join(media.relative_path());
        verify_file(&path, &media)?;
        let pattern = out.join(format!("{label}-%04d.png"));
        let filter =
            format!("fps={PREVIEW_FPS},scale=512:512:force_original_aspect_ratio=decrease");
        use std::ffi::OsStr;
        let mut args: Vec<_> = [
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-threads",
            "1",
            "-nostdin",
            "-f",
            "mov",
            "-enable_drefs",
            "0",
            "-use_absolute_path",
            "0",
            "-i",
        ]
        .iter()
        .map(OsStr::new)
        .collect();
        args.push(path.as_os_str());
        args.extend(
            [
                "-map",
                "0:v:0",
                "-an",
                "-sn",
                "-vf",
                &filter,
                "-frames:v",
                "150",
                "-threads",
                "1",
            ]
            .into_iter()
            .map(OsStr::new),
        );
        args.push(pattern.as_os_str());
        run("ffmpeg", &args, 18)?;
        let mut frames = fs::read_dir(out)
            .map_err(err)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with(label) && s.ends_with(".png"))
            })
            .collect::<Vec<_>>();
        frames.sort();
        if frames.is_empty() {
            return Err("No preview frames decoded.".into());
        }
        Ok(frames)
    }
    let before = side(root, dir.path(), "before-", before)?;
    let after = side(root, dir.path(), "after-", after)?;
    Ok(Preview {
        _dir: dir,
        before,
        after,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn fixture() -> TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("aetherflow-project.json"),
            br#"{"id":"fixture-workspace"}"#,
        )
        .unwrap();
        d
    }
    fn image(root: &Path, name: &str, color: [u8; 4]) -> PathBuf {
        let p = root.join(name);
        image::RgbaImage::from_pixel(16, 12, image::Rgba(color))
            .save(&p)
            .unwrap();
        p
    }
    fn request(root: &Path) -> Publish {
        Publish {
            name: "Camera <obstruction>".into(),
            summary: "Recovery now resumes after clearing the obstacle.".into(),
            unity_project_path: root.to_owned(),
            project_id: Some("fixture-workspace".into()),
            category: Category::BugFix,
            checks: vec!["Recorded editor replay only".into()],
            task_ids: vec!["42".into()],
            evidence: BTreeMap::from([
                (Role::Before, image(root, "before.png", [10, 20, 30, 255])),
                (Role::After, image(root, "after.png", [60, 70, 80, 255])),
            ]),
            missing_evidence: BTreeMap::from([(
                Role::Gif,
                "No GIF captured; still evidence is attached.".into(),
            )]),
            video_views: None,
            idempotency_key: "camera-run-2026-01".into(),
        }
    }

    #[test]
    fn legacy_manifest_idempotency_history_and_portable_export() {
        let project = fixture();
        let root = project.path();
        let mut req = request(root);
        let source = req.evidence[&Role::Before].clone();
        for p in req.evidence.values_mut() {
            *p = PathBuf::from(p.file_name().unwrap());
        }
        let manifest = root.join("manifest.json");
        fs::write(&manifest, serde_json::to_string(&req).unwrap()).unwrap();
        let req = read_manifest(&manifest).unwrap();
        let allowed = vec!["42".to_owned()];
        assert!(
            publish(root, req.clone(), &[])
                .unwrap_err()
                .contains("linked task")
        );
        let one = publish(root, req.clone(), &allowed).unwrap();
        assert_eq!(one.report.revision, 1);
        assert_eq!(one.artifacts.len(), 2);
        let retry = publish(root, req.clone(), &allowed).unwrap();
        assert!(retry.replayed);
        assert_eq!(retry.report.id, one.report.id);
        let mut conflict = req;
        conflict.summary.push_str(" Changed.");
        assert!(
            publish(root, conflict, &allowed)
                .unwrap_err()
                .contains("different")
        );
        assert!(source.is_file());
        assert_eq!(Book::backup_files(root).unwrap().len(), 3);

        let new = image(root, "fixed.png", [180, 190, 20, 255]);
        let edit_req = Replacement {
            id: one.report.id.clone(),
            expected_revision: 1,
            role: Role::After,
            path: new,
            reason: "Use corrected capture".into(),
            idempotency_key: "fix-evidence-2026-01".into(),
            view_id: None,
        };
        let replaced = replace(root, edit_req.clone()).unwrap();
        assert_eq!(replaced.report.revision, 2);
        assert!(replaced.report.history[0].previous.is_some());
        assert!(replace(root, edit_req.clone()).unwrap().replayed);
        let stale = Replacement {
            idempotency_key: "another-evidence-key".into(),
            ..edit_req
        };
        assert!(
            replace(root, stale)
                .unwrap_err()
                .contains("revision changed")
        );
        assert_eq!(Book::backup_files(root).unwrap().len(), 4);
        let archived = edit(root, &one.report.id, 2, Edit::Archive(true)).unwrap();
        assert!(archived.archived);
        assert!(edit(root, &one.report.id, 3, Edit::Archive(false)).is_ok());
        let target = tempfile::tempdir().unwrap();
        let html_path = export(root, &one.report.id, target.path()).unwrap();
        let doc = fs::read_to_string(&html_path).unwrap();
        assert!(doc.contains("Camera &lt;obstruction&gt;"));
        assert!(doc.contains("Use corrected capture"));
        assert!(doc.contains("evidence/"));
        assert_eq!(
            fs::read_dir(html_path.parent().unwrap().join("evidence"))
                .unwrap()
                .count(),
            3
        );
        assert_eq!(Book::open(root).unwrap().reports.len(), 1);
    }

    #[test]
    fn nested_and_unsafe_roles_are_rejected_before_publication() {
        let project = fixture();
        let mut req = request(project.path());
        req.evidence
            .insert(Role::AfterVideo, req.evidence[&Role::After].clone());
        assert!(
            publish(project.path(), req.clone(), &["42".into()])
                .unwrap_err()
                .contains("Both video roles")
        );
        req.missing_evidence
            .insert(Role::BeforeVideo, "No baseline".into());
        assert!(
            publish(project.path(), req.clone(), &["42".into()])
                .unwrap_err()
                .contains("extension")
        );
        let mut broken = request(project.path());
        broken
            .missing_evidence
            .insert(Role::Before, "Impossible: there is a file too.".into());
        assert!(publish(project.path(), broken, &["42".into()]).is_err());
        assert!(Book::open(project.path()).unwrap().reports.is_empty());
    }

    #[test]
    fn video_view_pairs_use_real_decode_under_ffmpeg_when_available() {
        if Command::new(tool("ffmpeg"))
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
            || Command::new(tool("ffprobe"))
                .arg("-version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_err()
        {
            return;
        }
        let project = fixture();
        let root = project.path();
        let mut req = request(root);
        req.evidence.clear();
        req.missing_evidence.clear();
        let clip = root.join("proof.mp4");
        let mut args: Vec<_> = [
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=128x72:rate=10",
            "-t",
            "0.5",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-threads",
            "1",
        ]
        .iter()
        .map(OsStr::new)
        .collect();
        args.push(clip.as_os_str());
        run("ffmpeg", &args, 15).expect("Generate isolated video fixture");
        req.video_views = Some(vec![ViewRequest {
            id: "front".into(),
            label: "Front".into(),
            evidence: BTreeMap::from([(Role::AfterVideo, clip)]),
            missing_evidence: BTreeMap::from([(
                Role::BeforeVideo,
                "No before filming exists.".into(),
            )]),
        }]);
        let published = publish(root, req, &["42".into()]).unwrap();
        let (before, after) = published.report.video_pair(Some(0));
        assert!(before.is_none());
        let media = after.unwrap();
        assert_eq!(
            (media.width, media.height, media.frame_count),
            (128, 72, Some(5))
        );
        let playable = preview(root, None, Some(media.clone())).unwrap();
        assert!(playable.before.is_empty());
        assert_eq!(playable.after.len(), 5);
    }
}
