//! Closed portable delivery of the exact current Asset Studio masters and,
//! for Composite only, the verified human-active scene. No caller paths.
use super::*;
use crate::{
    production::{MAX_DELIVERY_FBX, MasterExportFormat, asset_foliage, export_delivery_master},
    viewer_inspect::same_object,
};
use std::{io::Seek, time::{Duration, Instant}};

pub(crate) const STORE: &str = "asset-studio-exports";
const MANIFEST: &str = "manifest.json";
pub(crate) const FOLIAGE_README: &str = "README-foliage-Unity.txt";
const FOLIAGE_INSTRUCTIONS: &[u8] = b"Unity foliage material: assign the atlas to Base Color and Alpha, enable Alpha Clipping, start with cutoff 0.5, and use face settings suitable for the exported directed planes. FBX does not automatically configure the render pipeline.\n";
const MAX_MASTERS: usize = 128;
const MAX_ROWS: usize = 256;
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SOURCE_BYTES: u64 = 768 * 1024 * 1024;
const MAX_PAYLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const EXPORT_TIME: Duration = Duration::from_secs(600);
const UNSAFE: &str = "Unsafe Asset Studio export storage.";
const BAD_FILES: &str = "The saved export has a missing, unexpected, unsafe or changed file.";
const CHANGED: &str = "The Assembly job or its exact delivery inputs changed. Reopen Assembly.";
const ACCEPT_SCENE: &str =
    "Accept an intact current Composite scene before exporting. A Pending scene is not exported.";
const LIMIT: &str = "The export exceeds the native roster or file budget.";

pub(super) fn blocker(
    draft: &Draft,
    inputs: &Inputs,
    accepted_status: Option<&str>,
) -> Option<String> {
    if draft.stage != Stage::Assembly {
        return Some("Open Assembly before exporting.".into());
    }
    if catalog::placement::pending_id(draft).is_some() {
        return Some(catalog::placement::REVIEW_FIRST.into());
    }
    if !inputs.ready() {
        return Some(inputs.first_issue());
    }
    if !source_budget(
        inputs.masters.len(),
        inputs.sources.values().map(|src| src.bytes),
    ) {
        return Some(LIMIT.into());
    }
    if draft.mode == Mode::Composite && accepted_status != Some("accepted") {
        return Some(ACCEPT_SCENE.into());
    }
    None
}

fn source_budget(count: usize, bytes: impl IntoIterator<Item = u64>) -> bool {
    (1..=MAX_MASTERS).contains(&count)
        && bytes
            .into_iter()
            .try_fold(0u64, |sum, next| {
                if !(1..=crate::glb::MAX_FILE).contains(&next) {
                    return None;
                }
                sum.checked_add(next).filter(|n| *n <= MAX_SOURCE_BYTES)
            })
            .is_some()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MasterSource {
    name: String,
    source: MasterPin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SceneSource {
    candidate_id: Uuid,
    operation_id: Uuid,
    dependency_fingerprint: String,
    receipt_bytes: u64,
    receipt_sha256: String,
    evidence: AssemblyEvidence,
}

impl SceneSource {
    fn from(row: &Record) -> Self {
        Self {
            candidate_id: row.id,
            operation_id: row.operation_id,
            dependency_fingerprint: row.dependency_fingerprint.clone(),
            receipt_bytes: row.receipt_bytes,
            receipt_sha256: row.receipt_sha256.clone(),
            evidence: row.evidence.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Binding {
    job_id: String,
    workflow_id: String,
    mode: Mode,
    masters: Vec<MasterSource>,
    instances: Vec<AssemblyPlacement>,
    scene: Option<SceneSource>,
}

impl Binding {
    fn fingerprint(&self) -> R<String> {
        let data =
            serde_json::to_vec(self).map_err(|_| "Cannot bind the exact delivery inputs.")?;
        let mut h = Sha256::new();
        h.update(b"asset-studio/delivery/v1\0");
        h.update(data);
        Ok(format!("{:x}", h.finalize()))
    }

    fn valid(&self, draft: &Draft) -> bool {
        if self.job_id != draft.id
            || self.workflow_id != draft.workflow_id
            || self.mode != draft.mode
            || self.instances.len() > 10_000
            || !self
                .masters
                .windows(2)
                .all(|v| v[0].source.item_id < v[1].source.item_id)
            || !self.instances.windows(2).all(|v| v[0].id < v[1].id)
            || !source_budget(
                self.masters.len(),
                self.masters.iter().map(|m| m.source.bytes),
            )
            || !self.masters.iter().all(|m| {
                valid_text(&m.name, 240, false) && m.source.valid()
            })
        {
            return false;
        }
        let masters: BTreeSet<_> = self.masters.iter().map(|m| m.source.item_id).collect();
        if !self.instances.iter().all(|p| {
            p.valid_metadata() && masters.contains(&p.master_item_id) && !masters.contains(&p.id)
        }) {
            return false;
        }
        match (&self.scene, self.mode) {
            (None, Mode::PropSet) => true,
            (Some(scene), Mode::Composite) => {
                let assembly = Authority {
                    job_id: self.job_id.clone(),
                    workflow_id: self.workflow_id.clone(),
                    mode: self.mode,
                    masters: self.masters.iter().map(|m| m.source.clone()).collect(),
                    placements: self.instances.clone(),
                };
                !scene.candidate_id.is_nil()
                    && !scene.operation_id.is_nil()
                    && scene.candidate_id != scene.operation_id
                    && scene.evidence.valid()
                    && scene.evidence.instance_count == self.instances.len()
                    && (1..=MAX_RECEIPT).contains(&scene.receipt_bytes)
                    && valid_digest(&scene.receipt_sha256)
                    && assembly.valid(draft)
                    && assembly
                        .fingerprint()
                        .is_ok_and(|hash| hash == scene.dependency_fingerprint)
            }
            _ => false,
        }
    }

    fn expected_files(&self, glb: bool, fingerprint: &str) -> Vec<Expected> {
        let mut files = Vec::new();
        for master in &self.masters {
            for format in [Format::Fbx].into_iter().chain(glb.then_some(Format::Glb)) {
                let item = master.source.item_id;
                let stem = master_stem(&master.name);
                files.push(Expected {
                    path: format!("{stem}-{item}/{stem}.{}", format.ext()),
                    item_id: Some(item),
                    format,
                    source_hash: master.source.sha256.clone(),
                    exact_bytes: None,
                });
            }
            if let Some(foliage) = &master.source.foliage {
                let item = master.source.item_id;
                let stem = master_stem(&master.name);
                files.push(Expected {
                    path: format!("{stem}-{item}/textures/{}", asset_foliage::ATLAS),
                    item_id: Some(item),
                    format: Format::Png,
                    source_hash: foliage.atlas_sha256.clone(),
                    exact_bytes: Some((foliage.atlas_bytes, foliage.atlas_sha256.clone())),
                });
            }
        }
        if let Some(scene) = &self.scene {
            let evidence = &scene.evidence;
            for (name, format, bytes, hash) in [(
                SCENE_BLEND,
                Format::Blend,
                evidence.blend.bytes,
                &evidence.blend.sha256,
            )]
            .into_iter()
            .chain(glb.then_some((
                SCENE_GLB,
                Format::Glb,
                evidence.glb.bytes,
                &evidence.glb.sha256,
            ))) {
                files.push(Expected {
                    path: name.into(),
                    item_id: None,
                    format,
                    source_hash: evidence.blend.sha256.clone(),
                    exact_bytes: Some((bytes, hash.clone())),
                });
            }
        }
        if self.masters.iter().any(|m| m.source.foliage.is_some()) {
            files.push(Expected {
                path: FOLIAGE_README.into(),
                item_id: None,
                format: Format::Txt,
                source_hash: fingerprint.into(),
                exact_bytes: Some((FOLIAGE_INSTRUCTIONS.len() as u64, format!("{:x}", Sha256::digest(FOLIAGE_INSTRUCTIONS)))),
            });
        }
        files
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Fbx,
    Glb,
    Blend,
    Png,
    Txt,
}

impl Format {
    fn ext(self) -> &'static str {
        match self {
            Self::Fbx => "fbx",
            Self::Glb => "glb",
            Self::Blend => "blend",
            Self::Png => "png",
            Self::Txt => "txt",
        }
    }
    fn max(self) -> u64 {
        match self {
            Self::Fbx => MAX_DELIVERY_FBX,
            Self::Glb => crate::glb::MAX_FILE,
            Self::Blend => 512 * 1024 * 1024,
            Self::Png => asset_foliage::ATLAS_BYTES,
            Self::Txt => FOLIAGE_INSTRUCTIONS.len() as u64,
        }
    }
    fn from_worker(format: MasterExportFormat) -> Self {
        match format {
            MasterExportFormat::Fbx => Self::Fbx,
            MasterExportFormat::Glb => Self::Glb,
        }
    }
}

struct Expected {
    path: String,
    item_id: Option<Uuid>,
    format: Format,
    source_hash: String,
    exact_bytes: Option<(u64, String)>,
}

impl Expected {
    fn matches(&self, file: &Entry) -> bool {
        self.item_id == file.item_id
            && self.format == file.format
            && self.path == file.path
            && self.source_hash == file.source_hash
            && file.valid()
            && self
                .exact_bytes
                .as_ref()
                .is_none_or(|(n, sha)| *n == file.bytes && *sha == file.sha256)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    item_id: Option<Uuid>,
    path: String,
    format: Format,
    bytes: u64,
    sha256: String,
    source_hash: String,
}

impl Entry {
    fn valid(&self) -> bool {
        safe_path(&self.path)
            && valid_digest(&self.sha256)
            && valid_digest(&self.source_hash)
            && (1..=self.format.max()).contains(&self.bytes)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u8,
    operation_id: Uuid,
    export_id: Uuid,
    dependency_fingerprint: String,
    glb: bool,
    authority: Binding,
    files: Vec<Entry>,
    worker_reports: BTreeMap<Uuid, String>,
    warnings: Vec<String>,
}

impl Manifest {
    fn valid(&self, draft: &Draft, row: &ExportRecord) -> bool {
        if self.schema_version != 1
            || self.operation_id != row.operation_id
            || self.export_id != row.export_id
            || self.dependency_fingerprint != row.dependency_fingerprint
            || self.glb != row.glb
            || self.files.len() != row.file_count
            || self.warnings.len() > MAX_MASTERS
            || self.warnings.iter().any(|w| !valid_text(w, 512, false))
            || !self.authority.valid(draft)
            || self.authority.fingerprint().ok().as_ref() != Some(&row.dependency_fingerprint)
            || self.authority.scene.as_ref().map(|s| s.candidate_id) != row.scene_candidate_id
            || self.authority.scene.as_ref().is_some_and(|s| {
                !draft.scenes.0.iter().any(|historical| {
                    historical.status == ReviewState::Accepted
                        && historical.id == s.candidate_id
                        && SceneSource::from(historical) == *s
                })
            })
            || self.authority.masters.len() != self.worker_reports.len()
            || self.authority.masters.iter().any(|m| {
                self.worker_reports
                    .get(&m.source.item_id)
                    .is_none_or(|h| !valid_digest(h))
            })
        {
            return false;
        }
        let expected = self.authority.expected_files(self.glb, &self.dependency_fingerprint);
        expected.len() == self.files.len()
            && expected.iter().zip(&self.files).all(|(e, f)| e.matches(f))
            && self
                .files
                .iter()
                .try_fold(0u64, |sum, f| sum.checked_add(f.bytes))
                == Some(row.payload_bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExportRecord {
    job_id: String,
    workflow_id: String,
    operation_id: Uuid,
    export_id: Uuid,
    dependency_fingerprint: String,
    scene_candidate_id: Option<Uuid>,
    glb: bool,
    manifest_bytes: u64,
    manifest_sha256: String,
    payload_bytes: u64,
    file_count: usize,
}

impl ExportRecord {
    fn valid(&self, draft: &Draft) -> bool {
        self.job_id == draft.id
            && self.workflow_id == draft.workflow_id
            && !self.operation_id.is_nil()
            && !self.export_id.is_nil()
            && self.operation_id != self.export_id
            && valid_digest(&self.manifest_sha256)
            && valid_digest(&self.dependency_fingerprint)
            && (1..=MAX_MANIFEST_BYTES).contains(&self.manifest_bytes)
            && (1..=MAX_PAYLOAD_BYTES).contains(&self.payload_bytes)
            && (1..=(MAX_MASTERS * 3 + 3)).contains(&self.file_count)
            && match draft.mode {
                Mode::PropSet => self.scene_candidate_id.is_none(),
                Mode::Composite => self.scene_candidate_id.is_some_and(|id| !id.is_nil()),
            }
    }

    fn folder(&self) -> PathBuf {
        Path::new(STORE)
            .join(&self.job_id)
            .join(self.operation_id.to_string())
    }
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(in crate::asset_studio_jobs) struct Exports(Vec<ExportRecord>);

impl Exports {
    pub(super) fn at_capacity(&self) -> bool {
        self.0.len() >= MAX_ROWS
    }
    pub(in crate::asset_studio_jobs) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(in crate::asset_studio_jobs) fn valid(&self, drafts: &[&Draft]) -> bool {
        let mut ids = HashSet::new();
        self.0.len() <= MAX_ROWS
            && self.0.iter().all(|r| {
                ids.insert(r.operation_id)
                    && ids.insert(r.export_id)
                    && drafts.iter().any(|d| r.valid(d))
            })
    }

    pub(in crate::asset_studio_jobs) fn backup_files(
        &self,
        root: &Path,
        drafts: &[&Draft],
    ) -> R<Vec<(PathBuf, String)>> {
        let mut files = Vec::new();
        for record in &self.0 {
            let draft = drafts
                .iter()
                .find(|d| owns_record(record, d))
                .ok_or(BAD_FILES)?;
            let home = record.folder();
            let checked = verify_package(root, &home, draft, record)?;
            files.push((home.join(MANIFEST), record.manifest_sha256.clone()));
            files.extend(
                checked
                    .manifest
                    .files
                    .into_iter()
                    .map(|row| (home.join(row.path), row.sha256)),
            );
        }
        Ok(files)
    }
}

fn owns_record(row: &ExportRecord, draft: &Draft) -> bool {
    row.job_id == draft.id && row.workflow_id == draft.workflow_id
}

fn master_stem(name: &str) -> String {
    let mut result = "asset-".to_owned();
    for c in name.chars() {
        let c = if c.is_alphanumeric() { c } else { '-' };
        if result.len() + c.len_utf8() > 48 {
            break;
        }
        if c != '-' || !result.ends_with('-') {
            result.push(c);
        }
    }
    if result == "asset-" {
        result.push_str("item");
    }
    if result.ends_with('-') {
        result.pop();
    }
    result
}

fn valid_uuid(text: &str) -> bool {
    Uuid::try_parse(text).is_ok_and(|id| !id.is_nil() && id.to_string() == text)
}

fn valid_stem(stem: &str) -> bool {
    stem.len() <= 48
        && stem.strip_prefix("asset-").is_some_and(|name| {
            !name.is_empty()
                && !name.ends_with('-')
                && !name.starts_with('-')
                && !name.contains("--")
                && name.chars().all(|ch| ch.is_alphanumeric() || ch == '-')
        })
}

fn safe_master_stem(dir: &str) -> Option<&str> {
    let split = dir.len().saturating_sub(37);
    let stem = dir.get(..split)?;
    let id = dir.get(split..)?.strip_prefix('-')?;
    (valid_stem(stem) && valid_uuid(id)).then_some(stem)
}

pub(crate) fn safe_master_member(dir: &str, filename: &str) -> bool {
    safe_master_stem(dir)
        .and_then(|stem| filename.strip_prefix(stem))
        .is_some_and(|end| matches!(end, ".fbx" | ".glb"))
}

pub(crate) fn safe_master_atlas(dir: &str) -> bool {
    safe_master_stem(dir).is_some()
}

fn safe_path(path: &str) -> bool {
    match path.split('/').collect::<Vec<_>>().as_slice() {
        [SCENE_BLEND | SCENE_GLB | FOLIAGE_README] => true,
        [dir, filename] => safe_master_member(dir, filename),
        [dir, "textures", asset_foliage::ATLAS] => safe_master_atlas(dir),
        _ => false,
    }
}

struct DirectoryStamp {
    relative: PathBuf,
    stamp: fs::Metadata,
    expected: BTreeMap<String, bool>, // true = ordinary file, false = ordinary directory
}

struct VerifiedFolder {
    manifest: Manifest,
    directories: Vec<DirectoryStamp>,
    files: Vec<(PathBuf, fs::Metadata)>,
}

fn directory_stamp(
    root: &Path,
    member: &Path,
    expected: &BTreeMap<String, bool>,
) -> R<fs::Metadata> {
    let m = projects::checked(root, member)
        .map_err(|_| UNSAFE)?
        .filter(|m| m.is_dir())
        .ok_or(UNSAFE)?;
    let path = root.join(member);
    if projects::directory(&path).map_err(|_| UNSAFE)? != path {
        return Err(UNSAFE.into());
    }
    let mut seen = HashSet::new();
    for entry in fs::read_dir(&path).map_err(|_| BAD_FILES)? {
        let entry = entry.map_err(|_| BAD_FILES)?;
        let name = entry.file_name().into_string().map_err(|_| BAD_FILES)?;
        let kind = entry.file_type().map_err(|_| BAD_FILES)?;
        if !expected
            .get(&name)
            .is_some_and(|file| if *file { kind.is_file() } else { kind.is_dir() })
            || !seen.insert(name)
        {
            return Err(BAD_FILES.into());
        }
    }
    if seen.len() != expected.len() {
        return Err(BAD_FILES.into());
    }
    Ok(m)
}

fn read_member(
    root: &Path,
    path: &Path,
    size: u64,
    sha: &str,
    sink: impl Write,
) -> R<fs::Metadata> {
    let f = projects::open_regular_member(root, path).map_err(|_| BAD_FILES)?;
    let stamp = f.metadata().map_err(|_| BAD_FILES)?;
    if stamp.len() != size || projects::stream(f, sink, size).map_err(|_| BAD_FILES)?.1 != sha {
        return Err(BAD_FILES.into());
    }
    Ok(stamp)
}

fn recheck_files(root: &Path, stamps: &[(PathBuf, fs::Metadata)]) -> R<()> {
    for (path, old) in stamps {
        let current = projects::open_regular_member(root, path)
            .and_then(|f| f.metadata().map_err(|_| BAD_FILES.to_owned()))
            .map_err(|_| BAD_FILES)?;
        if !same_object(old, &current) {
            return Err(BAD_FILES.into());
        }
    }
    Ok(())
}

impl DirectoryStamp {
    fn recheck(&self, root: &Path) -> R<()> {
        if !same_object(
            &self.stamp,
            &directory_stamp(root, &self.relative, &self.expected)?,
        ) {
            return Err(BAD_FILES.into());
        }
        Ok(())
    }
}

impl VerifiedFolder {
    fn recheck(&self, root: &Path) -> R<()> {
        for dir in &self.directories {
            dir.recheck(root)?;
        }
        recheck_files(root, &self.files)
    }
}

fn verify_package(
    root: &Path,
    home: &Path,
    draft: &Draft,
    row: &ExportRecord,
) -> R<VerifiedFolder> {
    if !row.valid(draft) {
        return Err(BAD_FILES.into());
    }
    let manifest_path = home.join(MANIFEST);
    let mut raw = Vec::new();
    let stamp = read_member(
        root,
        &manifest_path,
        row.manifest_bytes,
        &row.manifest_sha256,
        &mut raw,
    )?;
    let manifest: Manifest = serde_json::from_slice(&raw).map_err(|_| BAD_FILES)?;
    if !manifest.valid(draft, row) {
        return Err(
            "The saved export manifest does not match its exact owner, inputs and payload.".into(),
        );
    }
    let mut files = vec![(manifest_path, stamp)];
    let mut levels = BTreeMap::from([(
        home.to_path_buf(),
        BTreeMap::from([(MANIFEST.to_owned(), true)]),
    )]);
    for file in &manifest.files {
        let mut parent = home.to_path_buf();
        let mut components = file.path.split('/').peekable();
        while let Some(child) = components.next() {
            let leaf = components.peek().is_none();
            if levels.entry(parent.clone()).or_default().insert(child.into(), leaf)
                .is_some_and(|old| old != leaf)
            {
                return Err(BAD_FILES.into());
            }
            parent.push(child);
        }
    }
    let directories = levels
        .into_iter()
        .map(|(relative, expected)| {
            let stamp = directory_stamp(root, &relative, &expected)?;
            Ok(DirectoryStamp {
                relative,
                stamp,
                expected,
            })
        })
        .collect::<R<Vec<_>>>()?;
    for member in &manifest.files {
        let path = home.join(&member.path);
        let stamp = read_member(root, &path, member.bytes, &member.sha256, std::io::sink())?;
        files.push((path, stamp));
    }
    let verified = VerifiedFolder {
        manifest,
        directories,
        files,
    };
    verified.recheck(root)?;
    Ok(verified)
}

struct LiveInputs {
    binding: Binding,
    sources: BTreeMap<Uuid, Source>,
    scene_folder: Option<PathBuf>,
    warnings: Vec<String>,
}

fn current_inputs(root: &Path, project: &str, book: &Book, draft: &Draft) -> R<LiveInputs> {
    if draft.stage != Stage::Assembly {
        return Err("Open Assembly before exporting.".into());
    }
    let inputs = catalog::assembly::resolve(root, project, book, draft)?;
    if !inputs.ready() {
        return Err(inputs.first_issue());
    }
    if !source_budget(
        inputs.masters.len(),
        inputs.sources.values().map(|s| s.bytes),
    ) {
        return Err(LIMIT.into());
    }
    let (scene, scene_folder) = if draft.mode == Mode::Composite {
        let plan = inputs.authority(draft).ok_or(ACCEPT_SCENE)?;
        let row = draft
            .scenes
            .active()
            .filter(|row| {
                plan.fingerprint()
                    .is_ok_and(|fp| fp == row.dependency_fingerprint)
            })
            .ok_or(ACCEPT_SCENE)?;
        let dir = row.folder(draft);
        let receipt = row.read(root, &dir, draft).map_err(|_| ACCEPT_SCENE)?;
        if receipt.authority != plan {
            return Err(ACCEPT_SCENE.into());
        }
        (Some(SceneSource::from(row)), Some(dir))
    } else {
        (None, None)
    };
    let masters = inputs
        .masters
        .iter()
        .map(|m| {
            let source = inputs.sources.get(&m.id).ok_or(CHANGED)?;
            Ok(MasterSource {
                name: m.name.clone(),
                source: MasterPin::from_source(m, source),
            })
        })
        .collect::<R<Vec<_>>>()?;
    let binding = Binding {
        job_id: draft.id.clone(),
        workflow_id: draft.workflow_id.clone(),
        mode: draft.mode,
        masters,
        instances: inputs.placements,
        scene,
    };
    if !binding.valid(draft) {
        return Err(CHANGED.into());
    }
    Ok(LiveInputs {
        binding,
        sources: inputs.sources,
        scene_folder,
        warnings: inputs.warnings,
    })
}

fn create_output(root: &Path, path: &Path) -> R<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(path))
        .map_err(|_| "Cannot stage an exact Asset Studio export file.".into())
}

fn payload_parents(root: &Path, member: &Path) -> R<Vec<PathBuf>> {
    let name = member.to_str().ok_or(UNSAFE)?;
    if !safe_path(name) {
        return Err(UNSAFE.into());
    }
    let mut current = PathBuf::new();
    let mut parents = Vec::new();
    let fields: Vec<_> = name.split('/').collect();
    for part in &fields[..fields.len() - 1] {
        current.push(part);
        match projects::checked(root, &current).map_err(|_| UNSAFE)? {
            Some(meta) if !meta.is_dir() => return Err(UNSAFE.into()),
            Some(_) => (),
            None => fs::create_dir(root.join(&current)).map_err(|_| UNSAFE)?,
        }
        if projects::directory(&root.join(&current)).map_err(|_| UNSAFE)? != root.join(&current) {
            return Err(UNSAFE.into());
        }
        parents.push(current.clone());
    }
    Ok(parents)
}

fn copy_to(src: fs::File, dst: fs::File, n: u64, sha: &str) -> R<()> {
    let mut dst = dst;
    if projects::stream(src, &mut dst, n).map_err(|_| BAD_FILES)?.1 != sha {
        return Err(BAD_FILES.into());
    }
    dst.sync_all()
        .map_err(|_| "Cannot sync an Asset Studio export file.".into())
}

fn budget_deadline(deadline: Instant) -> R<()> {
    if Instant::now() >= deadline {
        Err("The Asset Studio export reached its total time allowance.".into())
    } else {
        Ok(())
    }
}

fn push_payload(
    stage: &Path,
    expect: &Expected,
    source: fs::File,
    bytes: u64,
    sha: &str,
    total: &mut u64,
    entries: &mut Vec<Entry>,
) -> R<()> {
    let file = Entry {
        item_id: expect.item_id,
        format: expect.format,
        path: expect.path.clone(),
        bytes,
        sha256: sha.into(),
        source_hash: expect.source_hash.clone(),
    };
    if !expect.matches(&file) {
        return Err(BAD_FILES.into());
    }
    *total = total
        .checked_add(file.bytes)
        .filter(|n| *n <= MAX_PAYLOAD_BYTES)
        .ok_or(LIMIT)?;
    let path = Path::new(&file.path);
    payload_parents(stage, path)?;
    copy_to(
        source,
        create_output(stage, path)?,
        file.bytes,
        &file.sha256,
    )?;
    entries.push(file);
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    project_id: String,
    id: String,
    expected_revision: u64,
    #[serde(default)]
    glb: bool,
}

struct Exported {
    record: ExportRecord,
    manifest: Manifest,
}

fn workflow_is(draft: &Draft, project: &str, expected: u64) -> R<()> {
    if catalog::revision(draft, project, b"workflow") != expected {
        return Err(CHANGED.into());
    }
    Ok(())
}

fn run_export(root: &Path, project: &str, job: &str, revision: u64, glb: bool) -> R<Exported> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = current_job(&book, job)?;
    workflow_is(draft, project, revision)?;
    require_no_placement_proposal(draft)?;
    if book.assembly_exports.at_capacity() {
        return Err("The Asset Studio export history limit has been reached.".into());
    }
    let live = current_inputs(root, project, &book, draft)?;
    let fingerprint = live.binding.fingerprint()?;
    let deadline = Instant::now() + EXPORT_TIME;
    let scratch = tempfile::Builder::new()
        .prefix("aetherflow-asset-bundle-")
        .tempdir()
        .map_err(|_| "Cannot allocate a private Asset Studio export folder.")?;
    let staging = scratch.path().canonicalize().map_err(|_| UNSAFE)?;
    let mut entries = Vec::new();
    let mut reports = BTreeMap::new();
    let mut payload_bytes = 0u64;
    let names = live.binding.expected_files(glb, &fingerprint);
    let mut expected = names.iter();
    for master in &live.binding.masters {
        budget_deadline(deadline)?;
        check_project(root, project)?;
        let current_book = Book::load(root)?;
        if current_job(&current_book, job)? != draft {
            return Err(CHANGED.into());
        }
        let pin = live.sources.get(&master.source.item_id).ok_or(CHANGED)?;
        let src = projects::open_regular_member(root, &pin.relative).map_err(|_| CHANGED)?;
        export_delivery_master(
            src,
            pin.bytes,
            &pin.sha256,
            pin.foliage.as_ref().map(|f| f.media),
            glb,
            deadline,
            |report, files| {
                reports.insert(master.source.item_id, report.to_owned());
                for f in files {
                    let next = expected.next().ok_or(BAD_FILES)?;
                    if next.item_id != Some(master.source.item_id)
                        || next.format != Format::from_worker(f.format)
                    {
                        return Err(BAD_FILES.into());
                    }
                    budget_deadline(deadline)?;
                    push_payload(
                        &staging,
                        next,
                        f.file,
                        f.bytes,
                        &f.sha256,
                        &mut payload_bytes,
                        &mut entries,
                    )?;
                }
                Ok(())
            },
        )?;
        if let Some(foliage) = &pin.foliage {
            let next = expected.next().ok_or(BAD_FILES)?;
            if next.item_id != Some(master.source.item_id) || next.format != Format::Png {
                return Err(BAD_FILES.into());
            }
            budget_deadline(deadline)?;
            let source = projects::open_regular_member(root, &foliage.atlas_relative)
                .map_err(|_| BAD_FILES)?;
            push_payload(
                &staging, next, source, foliage.pin.atlas_bytes, &foliage.pin.atlas_sha256,
                &mut payload_bytes, &mut entries,
            )?;
        }
    }
    if let Some(folder) = &live.scene_folder {
        for _ in 0..1 + usize::from(glb) {
            let next = expected.next().ok_or(BAD_FILES)?;
            if next.item_id.is_some() || !matches!(next.format, Format::Blend | Format::Glb) {
                return Err(BAD_FILES.into());
            }
            let (bytes, sha) = next.exact_bytes.as_ref().ok_or(BAD_FILES)?;
            budget_deadline(deadline)?;
            let source = projects::open_regular_member(root, &folder.join(&next.path))
                .map_err(|_| ACCEPT_SCENE)?;
            push_payload(
                &staging,
                next,
                source,
                *bytes,
                sha,
                &mut payload_bytes,
                &mut entries,
            )?;
        }
    }
    if live.binding.masters.iter().any(|m| m.source.foliage.is_some()) {
        let next = expected.next().ok_or(BAD_FILES)?;
        if next.path != FOLIAGE_README || next.format != Format::Txt || next.item_id.is_some() {
            return Err(BAD_FILES.into());
        }
        let (bytes, sha) = next.exact_bytes.as_ref().ok_or(BAD_FILES)?;
        budget_deadline(deadline)?;
        let mut source = tempfile::tempfile_in(&staging).map_err(|_| BAD_FILES)?;
        source.write_all(FOLIAGE_INSTRUCTIONS).and_then(|()| source.rewind()).map_err(|_| BAD_FILES)?;
        push_payload(&staging, next, source, *bytes, sha, &mut payload_bytes, &mut entries)?;
    }
    if expected.next().is_some() {
        return Err(BAD_FILES.into());
    }
    let manifest = Manifest {
        schema_version: 1,
        operation_id: Uuid::new_v4(),
        export_id: Uuid::new_v4(),
        dependency_fingerprint: fingerprint.clone(),
        glb,
        authority: live.binding,
        files: entries,
        worker_reports: reports,
        warnings: live.warnings,
    };
    let raw = serde_json::to_vec_pretty(&manifest)
        .map_err(|_| "Cannot encode the Asset Studio delivery manifest.")?;
    let record = ExportRecord {
        job_id: job.into(),
        workflow_id: draft.workflow_id.clone(),
        operation_id: manifest.operation_id,
        export_id: manifest.export_id,
        dependency_fingerprint: fingerprint,
        scene_candidate_id: manifest.authority.scene.as_ref().map(|s| s.candidate_id),
        glb,
        manifest_bytes: raw.len() as u64,
        manifest_sha256: format!("{:x}", Sha256::digest(&raw)),
        payload_bytes,
        file_count: manifest.files.len(),
    };
    if !record.valid(draft) || !manifest.valid(draft, &record) {
        return Err(BAD_FILES.into());
    }
    publish_delivery(
        root, project, draft, revision, &record, &manifest, &staging, &raw, deadline,
    )?;
    Ok(Exported { record, manifest })
}

fn require_no_placement_proposal(draft: &Draft) -> R<()> {
    if catalog::placement::pending_id(draft).is_some() {
        return Err(catalog::placement::REVIEW_FIRST.into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn publish_delivery(
    root: &Path,
    project: &str,
    draft: &Draft,
    revision: u64,
    row: &ExportRecord,
    manifest: &Manifest,
    scratch: &Path,
    raw_manifest: &[u8],
    deadline: Instant,
) -> R<()> {
    budget_deadline(deadline)?;
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let before = Book::load(root)?;
    let current = current_job(&before, &draft.id)?;
    workflow_is(current, project, revision)?;
    require_no_placement_proposal(current)?;
    if current != draft
        || current_inputs(root, project, &before, current)?.binding != manifest.authority
    {
        return Err(CHANGED.into());
    }
    let mut after = Book::load(root)?;
    if before != after {
        return Err(CHANGED.into());
    }
    after.assembly_exports.0.push(row.clone());
    if !after.assembly_exports.valid(&after.owned_drafts().collect::<Vec<_>>()) {
        return Err(
            "The export history limit or exact export identity failed verification.".into(),
        );
    }
    after.check_size()?;
    let parent = Path::new(STORE).join(&draft.id);
    let folder = root.join(&parent);
    let destination = root.join(row.folder());
    let mut made_home = false;
    let mut made_parent = false;
    let prepare_dir = |path: &Path, made: &mut bool| -> R<()> {
        if projects::checked(root, path).map_err(|_| UNSAFE)?.is_none() {
            fs::create_dir(root.join(path)).map_err(|_| UNSAFE)?;
            *made = true;
            projects::sync_dir(&root.join(path.parent().unwrap_or(Path::new(""))));
        }
        if !projects::checked(root, path)
            .map_err(|_| UNSAFE)?
            .is_some_and(|m| m.is_dir())
            || projects::directory(&root.join(path)).map_err(|_| UNSAFE)? != root.join(path)
        {
            return Err(UNSAFE.into());
        }
        Ok(())
    };
    let publish = (|| -> R<()> {
        prepare_dir(Path::new(STORE), &mut made_home)?;
        prepare_dir(&parent, &mut made_parent)?;
        let staged = tempfile::Builder::new()
            .prefix(".delivery-")
            .tempdir_in(&folder)
            .map_err(|_| "Cannot stage the completed Asset Studio export.")?;
        let stage = staged.path();
        let mut dirs = BTreeSet::new();
        for entry in &manifest.files {
            budget_deadline(deadline)?;
            let path = Path::new(&entry.path);
            dirs.extend(payload_parents(stage, path)?);
            let src = projects::open_regular_member(scratch, path).map_err(|_| BAD_FILES)?;
            copy_to(src, create_output(stage, path)?, entry.bytes, &entry.sha256)?;
        }
        let mut out = create_output(stage, Path::new(MANIFEST))?;
        out.write_all(raw_manifest)
            .and_then(|()| out.sync_all())
            .map_err(|_| "Cannot write the verified Asset Studio export manifest.")?;
        drop(out);
        for dir in dirs.iter().rev() {
            projects::sync_dir(&stage.join(dir));
        }
        let verified = verify_package(
            root,
            stage.strip_prefix(root).map_err(|_| UNSAFE)?,
            draft,
            row,
        )?;
        projects::sync_dir(stage);
        let last = Book::load(root)?;
        let (latest, authorized) = projects::capture_delivery_reads(root, || {
            current_inputs(root, project, &last, draft)
        })?;
        if last != before || latest.binding != manifest.authority || Book::load(root)? != before
        {
            return Err(CHANGED.into());
        }
        check_project(root, project)?;
        budget_deadline(deadline)?;
        verified.recheck(root)?;
        authorized.recheck(root)?;
        if projects::directory(&folder).map_err(|_| UNSAFE)? != folder {
            return Err(UNSAFE.into());
        }
        publish_reference_folder(stage, &destination)
            .map_err(|_| "Cannot publish the exact completed Asset Studio export.")?;
        projects::sync_dir(&folder);
        if let Err(why) = after.save(root) {
            for member in &manifest.files {
                let _ = fs::remove_file(destination.join(&member.path));
            }
            let _ = fs::remove_file(destination.join(MANIFEST));
            for child in dirs.into_iter().rev() {
                let _ = fs::remove_dir(destination.join(child));
            }
            let _ = fs::remove_dir(&destination);
            projects::sync_dir(&folder);
            return Err(why);
        }
        Ok(())
    })();
    if publish.is_err() {
        if made_parent && fs::remove_dir(&folder).is_ok() {
            projects::sync_dir(&root.join(STORE));
        }
        if made_home && fs::remove_dir(root.join(STORE)).is_ok() {
            projects::sync_dir(root);
        }
    }
    publish
}

pub(crate) fn export_mcp(root: &Path, project: &str, input: Request) -> R<Value> {
    if input.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let done = run_export(root, project, &input.id, input.expected_revision, input.glb)?;
    let folder = done.record.folder();
    Ok(json!({
        "operationId":done.record.operation_id, "exportId":done.record.export_id,
        "directory":folder.to_string_lossy().replace('\\',"/"),
        "manifestSha256":done.record.manifest_sha256, "manifestBytes":done.record.manifest_bytes,
        "manifest":done.manifest
    }))
}

#[derive(Clone)]
pub(crate) struct Summary {
    pub(crate) operation_id: Uuid,
    pub(crate) file_count: usize,
    pub(crate) glb: bool,
    pub(crate) scene_candidate_id: Option<Uuid>,
}

impl From<&ExportRecord> for Summary {
    fn from(row: &ExportRecord) -> Self {
        Self {
            operation_id: row.operation_id,
            file_count: row.file_count,
            glb: row.glb,
            scene_candidate_id: row.scene_candidate_id,
        }
    }
}

pub(crate) enum Latest {
    Missing,
    Current(Summary),
    Stale,
}

fn desktop_scope<'a>(book: &'a Book, shown: &Draft) -> R<&'a Draft> {
    let current = current_job(book, &shown.id)?;
    if current != shown || current.stage != Stage::Assembly {
        return Err(CHANGED.into());
    }
    Ok(current)
}

pub(crate) fn desktop_export(root: &Path, project: &str, shown: &Draft) -> R<Summary> {
    let done = run_export(
        root,
        project,
        &shown.id,
        catalog::revision(shown, project, b"workflow"),
        true,
    )?;
    Ok(Summary::from(&done.record))
}

pub(crate) fn desktop_latest(root: &Path, project: &str, shown: &Draft) -> R<Latest> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = desktop_scope(&book, shown)?;
    let rows = book
        .assembly_exports
        .0
        .iter()
        .rev()
        .filter(|r| owns_record(r, draft))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Ok(Latest::Missing);
    }
    let Ok(live) = current_inputs(root, project, &book, draft) else {
        return Ok(Latest::Stale);
    };
    let fingerprint = live.binding.fingerprint()?;
    let start = Instant::now();
    let mut attempted = 0u64;
    let mut result = Latest::Stale;
    for row in rows
        .into_iter()
        .filter(|r| r.dependency_fingerprint == fingerprint)
    {
        attempted = attempted.saturating_add(row.payload_bytes);
        if attempted > MAX_PAYLOAD_BYTES * 3 || start.elapsed() > Duration::from_secs(30) {
            return Err("Prior export verification reached its read budget. Prepare a new export if needed.".into());
        }
        if verify_package(root, &row.folder(), draft, row)
            .is_ok_and(|sealed| sealed.manifest.authority == live.binding)
        {
            result = Latest::Current(Summary::from(row));
            break;
        }
    }
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err(CHANGED.into());
    }
    Ok(result)
}

pub(crate) struct CheckedExportFolder {
    record: ExportRecord,
    verified: VerifiedFolder,
    inputs: projects::DeliveryReads,
    active_scene: Option<DirectoryStamp>,
}

impl CheckedExportFolder {
    pub(crate) fn path_for_dispatch(
        &self,
        root: &Path,
        project: &str,
        shown: &Draft,
    ) -> R<PathBuf> {
        check_project(root, project)?;
        let book = Book::load(root)?;
        let draft = desktop_scope(&book, shown)?;
        if !book
            .assembly_exports
            .0
            .iter()
            .any(|r| owns_record(r, draft) && *r == self.record)
        {
            return Err(CHANGED.into());
        }
        self.verified.recheck(root)?;
        if let Some(scene) = &self.active_scene {
            scene.recheck(root).map_err(|_| CHANGED)?;
        }
        self.inputs.recheck(root)?;
        check_project(root, project)?;
        if Book::load(root)? != book {
            return Err(CHANGED.into());
        }
        Ok(root.join(self.record.folder()))
    }
}

pub(crate) fn desktop_open(
    root: &Path,
    project: &str,
    shown: &Draft,
    operation: Uuid,
) -> R<CheckedExportFolder> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = desktop_scope(&book, shown)?;
    let row = book
        .assembly_exports
        .0
        .iter()
        .find(|r| owns_record(r, draft) && r.operation_id == operation)
        .ok_or("The selected export does not belong to this Assembly job.")?;
    let (live, inputs) =
        projects::capture_delivery_reads(root, || current_inputs(root, project, &book, draft))?;
    if live.binding.fingerprint()? != row.dependency_fingerprint {
        return Err(CHANGED.into());
    }
    let active_scene = if let Some(relative) = live.scene_folder {
        let expected = [SCENE_BLEND, SCENE_GLB, RECEIPT]
            .into_iter()
            .map(|name| (name.to_owned(), true))
            .collect::<BTreeMap<_, _>>();
        let stamp = directory_stamp(root, &relative, &expected).map_err(|_| CHANGED)?;
        Some(DirectoryStamp {
            relative,
            stamp,
            expected,
        })
    } else {
        None
    };
    let verified = verify_package(root, &row.folder(), draft, row)?;
    if verified.manifest.authority != live.binding {
        return Err(CHANGED.into());
    }
    verified.recheck(root)?;
    if let Some(scene) = &active_scene {
        scene.recheck(root).map_err(|_| CHANGED)?;
    }
    inputs.recheck(root)?;
    check_project(root, project)?;
    if Book::load(root)? != book {
        return Err(CHANGED.into());
    }
    Ok(CheckedExportFolder {
        record: row.clone(),
        verified,
        inputs,
        active_scene,
    })
}

#[cfg(test)]
#[test]
fn native_asset_delivery_names_are_readable_closed_and_full_id_scoped() {
    let a = Uuid::from_u128(0xaaaa);
    let b = Uuid::from_u128(0xaaaa + 1);
    for name in [
        "NUL",
        "CON.txt",
        "..",
        "A/B \\C: *?",
        "雪 Двойник · Арка",
        &"雪".repeat(256),
    ] {
        let stem = master_stem(name);
        let da = format!("{stem}-{a}");
        let db = format!("{stem}-{b}");
        assert_ne!(da, db);
        assert!(stem.len() <= 48);
        for extension in ["fbx", "glb"] {
            assert!(safe_master_member(&da, &format!("{stem}.{extension}")));
            assert!(safe_master_member(&db, &format!("{stem}.{extension}")));
        }
        assert!(!safe_master_member(&da, "C:\\outside.glb"));
        assert!(!safe_master_member(&da, &format!("{stem}.png")));
        assert!(!safe_master_member(&da, &format!("{stem}.fbx.bak")));
    }
    assert!(!safe_master_member(
        &format!("asset-generic-{}", Uuid::nil()),
        "asset-generic.fbx"
    ));
    assert!(!safe_path(&format!("asset-a-{a}/../asset-a.fbx")));
    assert!(!safe_path(&format!("asset-a-{a}\\asset-a.fbx")));
}
