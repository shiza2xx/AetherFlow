//! Optional, offline Character Source plan. A version is guidance, never an
//! image/model decision. Exact source lineage is portable; the live ticket is not.
use super::*;
use crate::{
    characters::{self, Character, Reference},
    projects,
    viewer_inspect::same_object,
};
use serde_json::{Value, json};

const MAX_VERSIONS: usize = 64;
pub(crate) const EDIT_BYTES: usize = 4 * 60_000;
const MARKDOWN_BYTES: u64 = 3 * 60_000;
const STALE: &str = "The saved Character Source changed. Reopen Source artwork.";
pub(crate) const SOURCE_REFRESH_STALE: &str =
    "Source artwork changed. Click Refresh source references and try again.";
const ART_MISSING: &str = "Add source artwork before saving a reference plan.";
const ART_UNVERIFIED: &str =
    "The exact saved source artwork could not be verified. Reopen Source artwork.";
const PLAN_NEEDED: &str = "Save a current reference plan, or turn off Use a reference plan.";
const PLAN_EARLIER: &str =
    "The saved plan belongs to earlier source artwork or character details. Save a new version.";
const PLAN_UNVERIFIED: &str = "The exact saved reference plan could not be verified. Save a new version in Source artwork, or turn plan use off there.";
const STOPPED: &str = "The reference plan action was closed. Reopen Source artwork.";

const HEADINGS: [&str; 9] = [
    "User goals",
    "Visible evidence",
    "Assumptions for hidden parts",
    "Identity and proportions",
    "Painterly style",
    "Hair at rest",
    "Clothing, attachments and asymmetry from the character's own left and right",
    "Shared front, side and back assumptions",
    "Validation landmarks",
];

/// A returned analysis is only a candidate, using the same validation as manual Save.
pub(super) fn validate_returned_plan(text:&str) -> R<String> {
    let first=text.trim_start().lines().next().unwrap_or_default().trim();
    if first!="# Character reference plan" {
        return Err("Codex did not return a plain Character reference plan.".into());
    }
    validate(text)
}

pub(crate) fn template() -> String {
    let mut text = "# Character reference plan\n".to_owned();
    for (i, title) in HEADINGS.iter().enumerate() {
        text.push_str(&format!(
            "\n## {title}\n- {}\n",
            if i == 2 { "Assumption: " } else { "" }
        ));
    }
    text
}

fn placeholder(s: &str) -> bool {
    s.is_empty()
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "todo" | "tbd" | "n/a" | "none"
        )
        || s.chars().all(|c| c == '?')
        || (s.starts_with('[') && s.ends_with(']') && !s.contains('\n'))
}

fn assumption(line: &str) -> Option<String> {
    let s = line.trim_start().strip_prefix(['-', '*'])?;
    let (name, content) = s.split_once(':')?;
    matches!(
        name.trim().to_lowercase().as_str(),
        "assumption" | "допущение" | "предположение"
    )
    .then(|| content.trim().to_owned())
}

/// Character's nine headings, not Asset Studio's plan schema. Like the legacy
/// validator, limits are UTF-16 units and saved text is CRLF-normalized/trimmed.
fn validate(raw: &str) -> R<String> {
    if raw.len() > EDIT_BYTES {
        return Err("The reference plan is longer than 60,000 characters.".into());
    }
    let normalized = raw.replace("\r\n", "\n");
    let text = normalized.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
    {
        return Err("The reference plan contains an unsupported control character.".into());
    }
    match text.encode_utf16().count() {
        0..160 => return Err("The reference plan is too short. Include the requested sections and concrete landmarks.".into()),
        160..=60_000 => (),
        _ => return Err("The reference plan is longer than 60,000 characters.".into()),
    }
    // Like the legacy ATX recognizer, an unindented heading with 1–4 hashes
    // ends the preceding section. The first exact case-insensitive title wins.
    let lines: Vec<_> = text.lines().collect();
    let headings: Vec<_> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let n = line.bytes().take_while(|c| *c == b'#').count();
            if !(1..=4).contains(&n) || !line[n..].starts_with(char::is_whitespace) {
                return None;
            }
            let title = line[n..].trim();
            (!title.is_empty()).then_some((i, title))
        })
        .collect();
    for (section, title) in HEADINGS.iter().enumerate() {
        let (i, &(start, _)) = headings
            .iter()
            .enumerate()
            .find(|(_, (_, found))| found.eq_ignore_ascii_case(title))
            .ok_or_else(|| format!("The reference plan is missing the “{title}” section."))?;
        let body = &lines[start + 1..headings.get(i + 1).map_or(lines.len(), |row| row.0)];
        let parts = body
            .iter()
            .map(|line| {
                let trimmed = line.trim();
                trimmed
                    .strip_prefix(['-', '*'])
                    .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                    .map_or(trimmed, str::trim)
            })
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>();
        let content = parts.join("\n");
        if content.encode_utf16().count() < 12 || parts.iter().all(|line| placeholder(line)) {
            return Err(format!("The “{title}” section needs concrete content."));
        }
        let assumptions: Vec<_> = body.iter().filter_map(|line| assumption(line)).collect();
        if assumptions.iter().any(|s| placeholder(s)) {
            return Err("Every hidden-part assumption needs a concrete description.".into());
        }
        if section == 2 && !assumptions.iter().any(|s| s.encode_utf16().count() >= 6) {
            return Err(
                "Label and describe hidden-part assumptions with “Assumption:” or “Допущение:”."
                    .into(),
            );
        }
    }
    Ok(text.to_owned())
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PlanState {
    enabled: bool,
    versions: Vec<Version>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Version {
    card_id: String,
    lineage_sha256: String,
    sha256: String,
    bytes: u64,
}

impl Version {
    fn name(&self) -> String {
        format!("{}.md", self.sha256)
    }

    fn read(&self, root: &Path, folder: &Path) -> R<String> {
        let member = plan_member(folder, self);
        let file = projects::open_regular_member(root, &member).map_err(|_| PLAN_UNVERIFIED)?;
        if file.metadata().map_err(|_| PLAN_UNVERIFIED)?.len() != self.bytes {
            return Err(PLAN_UNVERIFIED.into());
        }
        let mut raw = Vec::with_capacity(self.bytes as usize);
        let (size, digest) =
            projects::stream(file, &mut raw, self.bytes).map_err(|_| PLAN_UNVERIFIED)?;
        if size != self.bytes || digest != self.sha256 {
            return Err(PLAN_UNVERIFIED.into());
        }
        let text = String::from_utf8(raw).map_err(|_| PLAN_UNVERIFIED)?;
        if validate(&text).as_deref() != Ok(text.as_str()) {
            return Err(PLAN_UNVERIFIED.into());
        }
        Ok(text)
    }
}

fn plan_member(folder: &Path, version: &Version) -> PathBuf {
    folder.join(FILES).join(version.name())
}

impl PlanState {
    pub(super) fn is_empty(&self) -> bool {
        !self.enabled && self.versions.is_empty()
    }
    pub(super) fn valid(&self) -> bool {
        self.versions.len() <= MAX_VERSIONS
            && self.versions.iter().all(|v| {
                characters::valid_id(&v.card_id)
                    && self
                        .versions
                        .first()
                        .is_some_and(|first| first.card_id == v.card_id)
                    && valid_digest(&v.lineage_sha256)
                    && valid_digest(&v.sha256)
                    && (160..=MARKDOWN_BYTES).contains(&v.bytes)
            })
    }

    pub(super) fn backup_paths(&self, dir: &Path) -> R<Vec<PathBuf>> {
        if !self.versions.is_empty() {
            owned_dir(&dir.join(FILES), false)?;
        }
        self.versions
            .iter()
            .map(|v| {
                let path = plan_member(dir, v);
                if dir.file_name().and_then(|n| n.to_str()) != Some(&v.card_id)
                    || marked(&path)?.metadata().map_err(err)?.len() != v.bytes
                {
                    return Err("Invalid saved Character reference-plan member.".into());
                }
                Ok(path)
            })
            .collect()
    }
}

impl Route {
    pub(crate) fn character_plan_enabled(&self) -> bool {
        self.character_plan.enabled
    }
    pub(crate) fn character_plan_versions(&self) -> usize {
        self.character_plan.versions.len()
    }
}

fn owner_lineage(card: &Character) -> R<String> {
    Ok(digest(
        &serde_json::to_vec(&json!({
            "kind":"character",
            "cardId":card.id,
            "name":card.name,
            "references":card.references,
            "plannerOrigin":card.planner_origin,
        }))
        .map_err(err)?,
    ))
}

fn read_card(root: &Path, card: &str) -> R<Character> {
    projects::open_regular_member(root, Path::new(characters::INDEX))
        .and_then(characters::Catalog::from_stream)
        .ok()
        .and_then(|catalog| catalog.get(card).cloned())
        .ok_or_else(|| STALE.into())
}

pub(super) fn source_file(
    root: &Path,
    folder: &Path,
    reference: &Reference,
    out: impl Write,
) -> R<()> {
    let path = reference.source(folder);
    let file = projects::open_regular_member(root, &path).map_err(|_| ART_UNVERIFIED)?;
    let len = file.metadata().map_err(|_| ART_UNVERIFIED)?.len();
    if !(1..=MAX_IMAGE).contains(&len)
        || projects::stream(file, out, len).map_err(|_| ART_UNVERIFIED)?
            != (len, reference.digest().to_owned())
    {
        return Err(ART_UNVERIFIED.into());
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SourceScope {
    root: PathBuf,
    project: String,
    card_id: String,
    revision: u64,
    lineage: String,
}

impl SourceScope {
    pub(crate) fn new(root: &Path, project: &str, card: &Character, revision: u64) -> R<Self> {
        if !characters::valid_id(&card.id)
            || !projects::valid_id(project)
            || card.references.len() > 40
        {
            return Err(STALE.into());
        }
        Ok(Self {
            root: root.to_path_buf(),
            project: project.to_owned(),
            card_id: card.id.clone(),
            revision,
            lineage: owner_lineage(card)?,
        })
    }

    fn relative(&self) -> PathBuf {
        Path::new("characters").join(&self.card_id)
    }
    fn folder(&self) -> PathBuf {
        self.root.join(self.relative())
    }

    fn checked_card(&self) -> R<Character> {
        let card = read_card(&self.root, &self.card_id)?;
        if owner_lineage(&card)? != self.lineage {
            return Err(SOURCE_REFRESH_STALE.into());
        }
        Ok(card)
    }

    fn load(&self) -> R<(Route, Character)> {
        let (root, info) = projects::inspect_project(&self.root).map_err(|_| STALE)?;
        if root != self.root
            || info.id != self.project
            || !projects::checked(&self.root, &self.relative())
                .map_err(|_| STALE)?
                .is_some_and(|m| m.is_dir())
        {
            return Err(STALE.into());
        }
        let card = self.checked_card()?;
        let member = self.relative().join(INDEX);
        let route = if projects::checked(&self.root, &member)
            .map_err(|_| STALE)?
            .is_some()
        {
            projects::open_regular_member(&self.root, &member)
                .and_then(Route::from_stream)
                .map_err(|_| STALE)?
        } else {
            // Only this Stage 0 entry accepts a truly absent old index.
            Route::default()
        };
        if route.revision != self.revision
            || route
                .character_plan
                .versions
                .iter()
                .any(|v| v.card_id != self.card_id)
        {
            return Err(STALE.into());
        }
        Ok((route, card))
    }

    fn active(&self) -> R<(Route, Character)> {
        let (route, card) = self.load()?;
        if route.completed != 0 {
            return Err(
                "Open the active Source artwork stage before editing a reference plan.".into(),
            );
        }
        Ok((route, card))
    }

    fn unchanged(&self, expected: &Route) -> R<()> {
        if self.load()?.0 != *expected {
            return Err(STALE.into());
        }
        Ok(())
    }

    fn locks(&self, route: &Route) -> R<(File, File)> {
        // All Character return writers acquire Catalog before production.
        let catalog = projects::lease(&self.root, ".characters.lock")
            .map_err(|_| "The Character catalog is busy. Reopen Source artwork.")?;
        self.unchanged(route)?;
        let production = route
            .guard(&self.folder())
            .map_err(|_| "The production route changed or is busy. Reopen Source artwork.")?;
        self.unchanged(route)?;
        Ok((catalog, production))
    }

    fn verify_sources(&self) -> R<(Vec<String>, projects::DeliveryReads)> {
        projects::capture_project_reads(&self.root, || {
            let card = self.checked_card()?;
            if card.references.is_empty() {
                return Err(ART_MISSING.into());
            }
            let mut hashes = Vec::with_capacity(card.references.len());
            for r in &card.references {
                source_file(&self.root, &self.relative(), r, io::sink())?;
                hashes.push(r.digest().to_owned());
            }
            Ok(hashes)
        })
    }

    pub(crate) fn status(&self) -> R<PlanStatus> {
        let (route, _) = self.load()?;
        let status = if !route.character_plan_enabled() {
            PlanStatus::Disabled
        } else if let Some(v) = route.character_plan.versions.last() {
            if v.lineage_sha256 != self.lineage {
                PlanStatus::Earlier
            } else {
                let verified = self.verify_sources().and_then(|(_, sources)| {
                    let plan =
                        current_guidance(&self.root, &self.card_id, &route)?.ok_or(PLAN_NEEDED)?;
                    sources.recheck(&self.root)?;
                    plan.recheck(&self.root)
                });
                match verified {
                    Ok(()) => PlanStatus::Current(route.character_plan_versions()),
                    Err(error) => PlanStatus::Unverified(error),
                }
            }
        } else {
            PlanStatus::Needed
        };
        self.unchanged(&route)?;
        Ok(status)
    }

    pub(crate) fn set_enabled(&self, enabled: bool, live: impl Fn() -> bool) -> R<Route> {
        check_live(&live)?;
        let (route, _) = self.active()?;
        let _locks = self.locks(&route)?;
        if route.character_plan_enabled() == enabled {
            return Ok(route);
        }
        let mut next = route.clone();
        next.character_plan.enabled = enabled;
        self.unchanged(&route)?;
        check_live(&live)?;
        next.save(&self.folder())?;
        Ok(next)
    }

    pub(crate) fn edit(&self) -> R<String> {
        let (route, card) = self.active()?;
        if !route.character_plan_enabled() {
            return Err(PLAN_NEEDED.into());
        }
        if card.references.is_empty() {
            return Err(ART_MISSING.into());
        }
        let text = if route
            .character_plan
            .versions
            .last()
            .is_some_and(|v| v.lineage_sha256 == self.lineage)
        {
            // A replacement for damaged history can start from the explicit
            // template, never from another version / owner.
            current_guidance(&self.root, &self.card_id, &route)
                .ok()
                .flatten()
                .map_or_else(template, |p| p.markdown)
        } else {
            template()
        };
        self.unchanged(&route)?;
        Ok(text)
    }

    pub(crate) fn review_returned(&self, markdown:&str) -> R<(String,String)> {
        let candidate=validate_returned_plan(markdown)?;
        let (route,_)=self.active()?;
        if !route.character_plan_enabled() {
            return Err(PLAN_NEEDED.into());
        }
        let (_, reads)=self.verify_sources()?;
        let original=self.edit()?;
        self.unchanged(&route)?;
        reads.recheck(&self.root).map_err(|_|ART_UNVERIFIED)?;
        Ok((candidate,original))
    }

    pub(crate) fn save(&self, raw: &str, live: impl Fn() -> bool) -> R<Route> {
        check_live(&live)?;
        let text = validate(raw)?;
        let (route, _) = self.active()?;
        let _locks = self.locks(&route)?;
        if !route.character_plan_enabled() {
            return Err(PLAN_NEEDED.into());
        }
        let (_, source) = self.verify_sources()?;
        let version = Version {
            card_id: self.card_id.clone(),
            lineage_sha256: self.lineage.clone(),
            sha256: digest(text.as_bytes()),
            bytes: text.len() as u64,
        };
        let folder = self.relative();
        if route.character_plan.versions.last() == Some(&version) {
            let plan = current_guidance(&self.root, &self.card_id, &route)?.ok_or(PLAN_NEEDED)?;
            self.unchanged(&route)?;
            source.recheck(&self.root).map_err(|_| ART_UNVERIFIED)?;
            plan.recheck(&self.root)?;
            check_live(&live)?;
            return Ok(route);
        }
        if route.character_plan.versions.len() >= MAX_VERSIONS {
            return Err(
                "This reference plan has 64 saved versions. Its history was not changed.".into(),
            );
        }
        let mut next = route.clone();
        next.character_plan.versions.push(version.clone());
        next.validate()?;
        self.unchanged(&route)?;
        source.recheck(&self.root).map_err(|_| ART_UNVERIFIED)?;
        check_live(&live)?;
        let mut staged = StagedMarkdown::new(&self.root, &folder, &version, text.as_bytes())?;
        let plan = current_guidance(&self.root, &self.card_id, &next)?.ok_or(PLAN_NEEDED)?;
        self.unchanged(&route)?;
        source.recheck(&self.root).map_err(|_| ART_UNVERIFIED)?;
        plan.recheck(&self.root)?;
        check_live(&live)?;
        next.save(&self.folder())?;
        staged.keep = true;
        Ok(next)
    }

    pub(crate) fn advance(&self, expected: &Route) -> R<Route> {
        let result: R<Route> = (|| {
            let (route, card) = self.active()?;
            if &route != expected {
                return Err(STALE.into());
            }
            // Plan off still needs the live ordered reference roster. An
            // attachment changes the Catalog, not the route revision.
            let _locks = self.locks(&route)?;
            let source = if route.character_plan_enabled() {
                let (source, stamp) = self.verify_sources()?;
                let plan = current_guidance(&self.root, &self.card_id, &route)?.ok_or(PLAN_NEEDED)?;
                self.unchanged(&route)?;
                stamp.recheck(&self.root).map_err(|_| ART_UNVERIFIED)?;
                plan.recheck(&self.root)?;
                source
            } else {
                if card.references.is_empty() {
                    return Err("Add at least one source reference on the character card.".into());
                }
                self.unchanged(&route)?;
                card.references.iter().map(|r| r.digest().to_owned()).collect()
            };
            let mut next = route;
            next.source = source;
            next.completed = 1;
            next.save(&self.folder())?;
            Ok(next)
        })();
        result.map_err(|error| {
            if error == STALE {
                SOURCE_REFRESH_STALE.into()
            } else {
                error
            }
        })
    }

    pub(crate) fn history(&self, one_based: usize) -> R<String> {
        let (route, _) = self.load()?;
        let version = one_based
            .checked_sub(1)
            .and_then(|i| route.character_plan.versions.get(i))
            .ok_or("That reference-plan version is not saved.")?;
        // Historical text is independent of the current source bytes.
        let (text, stamp) = projects::capture_project_reads(&self.root, || {
            version.read(&self.root, &self.relative())
        })
        .map_err(|_| PLAN_UNVERIFIED)?;
        self.unchanged(&route)?;
        stamp.recheck(&self.root).map_err(|_| PLAN_UNVERIFIED)?;
        Ok(text)
    }

    pub(crate) fn artwork(&self, index: usize) -> R<image::RgbaImage> {
        let (route, _) = self.load()?;
        let (image, stamp) = projects::capture_project_reads(&self.root, || {
            let card = self.checked_card()?;
            let selected = card.references.get(index).ok_or(ART_UNVERIFIED)?;
            let mut raw = Vec::new();
            source_file(&self.root, &self.relative(), selected, &mut raw)?;
            characters::reference_preview(raw, selected).map_err(|_| ART_UNVERIFIED.into())
        })?;
        self.unchanged(&route)?;
        stamp.recheck(&self.root).map_err(|_| ART_UNVERIFIED)?;
        Ok(image)
    }
}

fn check_live(live: &impl Fn() -> bool) -> R<()> {
    if !live() {
        return Err(STOPPED.into());
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PlanStatus {
    Disabled,
    Needed,
    Earlier,
    Unverified(String),
    Current(usize),
}

impl PlanStatus {
    pub(crate) fn note(&self) -> String {
        match self {
            Self::Disabled => {
                "Reference plan is off. Continue without it, or enable it to save local guidance."
                    .into()
            }
            Self::Needed => PLAN_NEEDED.into(),
            Self::Earlier => PLAN_EARLIER.into(),
            Self::Unverified(error) => error.clone(),
            Self::Current(version) => format!(
                "Version {version} verified for the current artwork. Continue separately to use it in Color prompt context."
            ),
        }
    }
}

/// Publish one immutable content address; keep old bytes even if rewritten
/// text hashes to an address already associated with earlier source artwork.
struct StagedMarkdown<'a> {
    root: &'a Path,
    member: PathBuf,
    new_file: Option<fs::Metadata>,
    created_dir: Option<fs::Metadata>,
    keep: bool,
}

impl<'a> StagedMarkdown<'a> {
    fn new(root: &'a Path, folder: &Path, version: &Version, text: &[u8]) -> R<Self> {
        let member = plan_member(folder, version);
        let parent = root.join(folder).join(FILES);
        // Record a just-created empty store so a refused first save does not
        // leave an unindexed plan package behind. Never remove older files.
        owned_dir(&root.join(folder), false).map_err(|_| PLAN_UNVERIFIED)?;
        let created_dir = match fs::create_dir(&parent) {
            Ok(()) => Some(fs::symlink_metadata(&parent).map_err(|_| PLAN_UNVERIFIED)?),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
            Err(_) => return Err(PLAN_UNVERIFIED.into()),
        };
        let mut out = Self {
            root,
            member,
            new_file: None,
            created_dir,
            keep: false,
        };
        let parent = owned_dir(&parent, false).map_err(|_| PLAN_UNVERIFIED)?;
        let checked = projects::checked(root, &out.member).map_err(|_| PLAN_UNVERIFIED)?;
        if checked.is_none() {
            let before = fs::symlink_metadata(&parent).map_err(|_| PLAN_UNVERIFIED)?;
            let mut tmp = tempfile::NamedTempFile::new_in(&parent).map_err(|_| PLAN_UNVERIFIED)?;
            tmp.write_all(text)
                .and_then(|_| tmp.as_file().sync_all())
                .map_err(|_| PLAN_UNVERIFIED)?;
            let after = fs::symlink_metadata(&parent).map_err(|_| PLAN_UNVERIFIED)?;
            if !after.is_dir()
                || !same_directory(&before, &after)
                || owned_dir(&parent, false).is_err()
            {
                return Err(PLAN_UNVERIFIED.into());
            }
            let file = tmp
                .persist_noclobber(root.join(&out.member))
                .map_err(|_| PLAN_UNVERIFIED)?;
            out.new_file = Some(file.metadata().map_err(|_| PLAN_UNVERIFIED)?);
            sync_dir(&parent);
        }
        Ok(out)
    }
}

impl Drop for StagedMarkdown<'_> {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        let path = self.root.join(&self.member);
        if self.new_file.as_ref().is_some_and(|before| {
            projects::open_regular_member(self.root, &self.member)
                .ok()
                .and_then(|f| f.metadata().ok())
                .is_some_and(|after| same_object(before, &after))
        }) {
            let _ = fs::remove_file(&path);
            if let Some(parent) = path.parent() {
                sync_dir(parent);
            }
        }
        if let (Some(before), Some(relative)) = (&self.created_dir, self.member.parent())
            && let Ok(Some(after)) = projects::checked(self.root, relative)
            && after.is_dir()
            && same_directory(before, &after)
        {
            let _ = fs::remove_dir(self.root.join(relative));
        }
    }
}

fn same_directory(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        (before.dev(), before.ino()) == (after.dev(), after.ino())
    }
    #[cfg(not(unix))]
    {
        before
            .created()
            .is_ok_and(|a| after.created().ok() == Some(a))
    }
}

pub(super) struct Guidance {
    version: usize,
    row: Version,
    markdown: String,
    stamps: projects::DeliveryReads,
}
impl Guidance {
    pub(super) fn pin(&self) -> Value {
        json!({"version":self.version,"sha256":self.row.sha256,"lineageSha256":self.row.lineage_sha256})
    }

    pub(super) fn quoted(&self) -> Value {
        json!({
            "role":"quoted-user-guidance",
            "version":self.version,
            "sha256":self.row.sha256,
            "lineageSha256":self.row.lineage_sha256,
            "markdown":self.markdown
        })
    }

    pub(super) fn recheck(&self, root: &Path) -> R<()> {
        self.stamps
            .recheck(root)
            .map_err(|_| PLAN_UNVERIFIED.into())
    }
}

/// Caller separately verifies its stage/route revision and exact original
/// image bytes. This reader pins the saved owner, version, and Markdown.
pub(super) fn current_guidance(root: &Path, card_id: &str, route: &Route) -> R<Option<Guidance>> {
    if !route.character_plan_enabled() {
        return Ok(None);
    }
    let row = route.character_plan.versions.last().ok_or(PLAN_NEEDED)?;
    if row.card_id != card_id {
        return Err(PLAN_EARLIER.into());
    }
    let (markdown, stamps) = projects::capture_project_reads(root, || {
        let card = read_card(root, card_id)?;
        if owner_lineage(&card)? != row.lineage_sha256 {
            return Err(PLAN_EARLIER.into());
        }
        row.read(root, &Path::new("characters").join(card_id))
    })?;
    Ok(Some(Guidance {
        version: route.character_plan_versions(),
        row: row.clone(),
        markdown,
        stamps,
    }))
}

#[cfg(test)]
#[path = "character_reference_plan_tests.rs"]
mod tests;
