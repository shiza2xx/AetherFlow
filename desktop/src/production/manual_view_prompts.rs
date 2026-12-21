//! Original manual-image-prompt behavior for native view and texture reference slots.
//! Prompts are inert text; this module never uses a generator or provider.
use super::{character_reference_plan::{self, Guidance}, staged_return::Scope, *};
use crate::{characters, projects, viewer_inspect::same_object};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[path = "color_correction.rs"]
mod color_correction;
pub(crate) use color_correction::{
    ColorCorrectionProof, ColorCorrectionTarget, CorrectionIntent, MAX_CORRECTION_NOTE,
};

#[path = "texture_package_copy.rs"]
mod texture_package_copy;
pub(crate) use texture_package_copy::Directory as CheckedCopyDirectory;
pub(super) use texture_package_copy::publish_final_copy;
pub(crate) use texture_package_copy::{TextureCopyDestination, TextureCopyTarget};

pub(crate) const MAX_PROMPT: usize = 20_000;
// Four color and four depth faces per part; front/back for up to 48 texture groups.
const MAX_MANUAL_PROMPT_SLOTS: usize = 16 + 48 * 2;
const MAX_PROMPT_BATCH: usize = 8;
const DEPTH_STYLE: &[u8] = include_bytes!(
    "../../../app/docs/skills/aetherflow-ai-depth-maps/references/depth-style-example.png"
);
const DEPTH_STYLE_SHA: &str = "579b7d25ec8f05fa036417cfe32ddac928017673f0a8861fee7b7669ab302adb";
const DEPTH_STYLE_ID: &str = "aetherflow-ai-depth-maps/references/depth-style-example.png";

const MAX_PROMPT_HISTORY: usize = 4;
const MAX_PROMPT_EDITS: usize = 3;
const MAX_REF_TOTAL: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedViewPrompt {
    recipe_sha256: String,
    prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    previous: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ViewPromptContextRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    #[serde(default)]
    purpose: PromptPurpose,
    group_id: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PromptPurpose {
    #[default]
    Color,
    Depth,
    #[serde(rename = "texture-reference")]
    TextureReference,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct SaveViewPromptsRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    outputs: Vec<ViewPromptInput>,
    group_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ViewPromptInput {
    slot_id: String,
    lineage_hash: String,
    prompt: String,
}

#[derive(Serialize, Debug, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
struct PromptReference {
    role: &'static str,
    slot_id: Option<String>,
    sha256: String,
    mime: &'static str,
    bytes: u64,
    #[serde(skip)]
    local_path: PathBuf,
    #[serde(skip)]
    local_name: Option<String>,
}

struct PromptInputs {
    originals: Vec<PromptReference>,
    anchors: BTreeMap<Part, Vec<PromptReference>>,
    plan: Option<Guidance>,
    sealed_images: Option<projects::DeliveryReads>,
    head_hair_mode: Option<HeadHairMode>,
}

pub(crate) struct PromptCopyProof {
    _guards: (File, File),
    inputs: Option<PromptInputs>,
}

impl PromptCopyProof {
    pub(crate) fn recheck(&self, root: &Path) -> R<()> {
        self.inputs.as_ref().map_or(Ok(()), |inputs| inputs.check_plan(root))
    }
}

impl PromptInputs {
    fn check_plan(&self, root: &Path) -> R<()> {
        if let Some(plan) = &self.plan {
            if let Some(reads) = &self.sealed_images {
                reads.recheck(root).map_err(|_| "The exact Color prompt inputs changed during verification.")?;
            }
            plan.recheck(root)?;
        }
        Ok(())
    }

    fn hair_for(&self, slot: Slot) -> Option<HeadHairMode> {
        if matches!(slot, Slot::View(Part::Head, _, false)) {
            self.head_hair_mode
        } else {
            None
        }
    }

    fn anchor_for(&self, part: Part, target: &str) -> Option<&PromptReference> {
        self.anchors
            .get(&part)?
            .iter()
            .find(|r| r.slot_id.as_deref() != Some(target))
    }
}

fn view_slot(slot: &str) -> Option<Slot> {
    slot_for(slot).filter(|s| matches!(s, Slot::View(..)))
}
fn prompt_slot(slot: &str) -> Option<Slot> {
    slot_for(slot).filter(|s| matches!(s, Slot::View(..) | Slot::Texture(..)))
}

#[cfg(test)]
fn color_slot(slot: &str) -> Option<Slot> {
    view_slot(slot).filter(|s| matches!(s, Slot::View(.., false)))
}

fn validate_prompt(raw: &str) -> R<&str> {
    let value = raw.trim();
    if value.len() > MAX_PROMPT
        || value.chars().count() < 24
        || value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(
            "Use a plain image prompt with at least 24 characters and at most 20,000 UTF-8 bytes."
                .into(),
        );
    }
    let lower = value.to_ascii_lowercase();
    if value.starts_with(['{', '['])
        || value.lines().any(|l| l.trim_start().starts_with("```"))
        || [
            "aetherflow stage request",
            "\"schemaversion\"",
            "\"requestid\"",
            "mcp__",
            "npm run",
            "node scripts/",
            "call imagegen",
            "open codex and paste",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return Err("Save the image description only, not a JSON, code or agent request.".into());
    }
    Ok(value)
}

impl Route {
    pub(super) fn validate_view_prompts(&self) -> R<()> {
        if self.manual_view_prompts.len() > MAX_MANUAL_PROMPT_SLOTS {
            return Err("Invalid manual view prompt history.".into());
        }
        for (slot, records) in &self.manual_view_prompts {
            let mut hashes = BTreeSet::new();
            if prompt_slot(slot).is_none()
                || records.is_empty()
                || records.len() > MAX_PROMPT_HISTORY
                || records.iter().any(|r| {
                    !valid_digest(&r.recipe_sha256)
                        || !hashes.insert(r.recipe_sha256.as_str())
                        || validate_prompt(&r.prompt) != Ok(r.prompt.as_str())
                        || r.previous.len() > MAX_PROMPT_EDITS
                        || r.previous
                            .iter()
                            .any(|text| validate_prompt(text) != Ok(text.as_str()))
                })
            {
                return Err("Invalid manual view prompt history.".into());
            }
        }
        Ok(())
    }
}

fn mime(ext: &str) -> Option<&'static str> {
    match ext {
        "png" => Some("image/png"),
        "jpg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn reference(
    root: &Path,
    path: &Path,
    format: &'static str,
    sha: &str,
    known_bytes: Option<u64>,
    role: &'static str,
    slot_id: Option<String>,
    total: &mut u64,
) -> R<PromptReference> {
    let member = path
        .strip_prefix(root)
        .map_err(|_| "Invalid reference scope.")?;
    let mut f = projects::open_regular_member(root, member)
        .map_err(|_| "A registered image reference is missing or unsafe.")?;
    let stamp = f
        .metadata()
        .map_err(|_| "Cannot read the image reference metadata.")?;
    let size = stamp.len();
    *total = total
        .checked_add(size)
        .ok_or("Reference image budget exceeded.")?;
    if size == 0
        || size > MAX_IMAGE
        || *total > MAX_REF_TOTAL
        || known_bytes.is_some_and(|n| n != size)
    {
        return Err("An image reference is changed or exceeds the reference byte budget.".into());
    }
    let mut head = [0; 16];
    f.read_exact(&mut head)
        .map_err(|_| "Cannot verify the image reference.")?;
    let expected = match format {
        "image/png" => image::ImageFormat::Png,
        "image/jpeg" => image::ImageFormat::Jpeg,
        "image/webp" => image::ImageFormat::WebP,
        _ => return Err("Unsupported manual image reference format.".into()),
    };
    if image::guess_format(&head).ok() != Some(expected) {
        return Err("The registered image reference format changed.".into());
    }
    let stream = std::io::Cursor::new(head).chain(f);
    let mut stream = stream.take(size + 1);
    let mut sha256 = Sha256::new();
    if io::copy(&mut stream, &mut sha256).map_err(|_| "Cannot hash the registered image.")? != size
        || format!("{:x}", sha256.finalize()) != sha
    {
        return Err("A registered image reference checksum changed.".into());
    }
    let after = projects::open_regular_member(root, member)
        .and_then(|f| f.metadata().map_err(err))
        .map_err(|_| "A registered image reference changed during verification.")?;
    if !same_object(&stamp, &after) {
        return Err("A registered image reference changed during verification.".into());
    }
    Ok(PromptReference {
        role,
        slot_id,
        sha256: sha.into(),
        mime: format,
        bytes: size,
        local_path: path.to_owned(),
        local_name: None,
    })
}

fn verified_originals(
    scope: &Scope,
    id: &str,
    source: &[String],
    total: &mut u64,
    seal_plan_only_art: bool,
) -> R<Vec<PromptReference>> {
    let catalog = projects::open_regular_member(scope.root, Path::new(characters::INDEX))
        .and_then(characters::Catalog::from_stream)
        .map_err(|_| "Cannot read the character's source-artwork catalog.")?;
    let card = catalog
        .get(id)
        .ok_or("Character not found in this project.")?;
    if !card
        .references
        .iter()
        .map(|r| r.digest())
        .eq(source.iter().map(String::as_str))
    {
        return Err("Source artwork changed; reopen the manual prompt context.".into());
    }
    let mut originals = Vec::new();
    for r in &card.references {
        let path = r.source(&scope.folder);
        if let Some(format) = path.extension().and_then(|e| e.to_str()).and_then(mime) {
            let mut original = reference(
                scope.root,
                &path,
                format,
                r.digest(),
                None,
                "original-source-art",
                None,
                total,
            )?;
            original.local_name = Some(r.name.clone());
            originals.push(original);
        } else if seal_plan_only_art {
            // GIF is valid Character Source for the plan but not an image
            // attachment in this exact existing Color prompt contract.
            let folder = scope.folder.strip_prefix(scope.root).map_err(|_| "Invalid source scope.")?;
            character_reference_plan::source_file(scope.root, folder, r, io::sink())?;
        }
    }
    if originals.is_empty() {
        return Err("The active character has no PNG, JPEG or WebP source artwork.".into());
    }
    Ok(originals)
}

fn load_inputs(scope: &Scope, id: &str, route: &Route, source: &[String]) -> R<PromptInputs> {
    let plan = character_reference_plan::current_guidance(scope.root, id, route)?;
    load_inputs_with_plan(scope, id, route, source, plan)
}

fn load_inputs_with_plan(
    scope: &Scope, id: &str, route: &Route, source: &[String], plan: Option<Guidance>,
) -> R<PromptInputs> {
    if let Some(plan) = plan {
        let (mut inputs, reads) = projects::capture_project_reads(scope.root, || {
            load_color_images(scope, id, route, source, true)
        })?;
        inputs.plan = Some(plan);
        inputs.sealed_images = Some(reads);
        inputs.check_plan(scope.root)?;
        Ok(inputs)
    } else {
        // In particular, the default/disabled input contract stays unchanged.
        load_color_images(scope, id, route, source, false)
    }
}

fn load_color_images(
    scope: &Scope, id: &str, route: &Route, source: &[String], seal_plan_only_art: bool,
) -> R<PromptInputs> {
    active_views(route)?;
    let mut total = 0;
    let originals = verified_originals(scope, id, source, &mut total, seal_plan_only_art)?;
    let mut anchors = BTreeMap::<Part, Vec<PromptReference>>::new();
    for slot in route.stage_slots(1) {
        let Slot::View(part, _, false) = slot else {
            continue;
        };
        let bucket = anchors.entry(part).or_default();
        if let Some(a) = route.get(slot)
            && bucket.len() < 2
        {
            bucket.push(reference(
                scope.root,
                &a.path(&scope.folder),
                mime(&a.extension).ok_or("Unsupported color anchor format.")?,
                &a.sha256,
                Some(a.bytes),
                "pending-canonical-color-anchor",
                Some(slot.key()),
                &mut total,
            )?);
        }
    }
    Ok(PromptInputs {
        originals, anchors, plan: None, sealed_images: None,
        head_hair_mode: route.head_hair_mode(),
    })
}

fn recipe(project: &str, id: &str, slot: Slot, inputs: &PromptInputs) -> R<(String, String)> {
    let Slot::View(part, _, false) = slot else {
        return Err("Choose an exact native color view slot.".into());
    };
    let mut value = json!({
        "definitionVersion":1,"id":id,"slot":slot.key(),"purpose":"color",
        "originals":inputs.originals,"pendingAnchor":inputs.anchor_for(part, &slot.key()),
    });
    if let Some(plan) = &inputs.plan {
        value["referencePlan"] = plan.pin();
    }
    if let Some(mode) = inputs.hair_for(slot) {
        value["headHairMode"] = json!(mode);
    }
    // Absence, not null, keeps the old recipe bytes/lineage unchanged.
    let recipe = digest(&serde_json::to_vec(&value).map_err(err)?);
    let lineage = digest(
        &serde_json::to_vec(&json!({"project":project,"recipeSha256":recipe})).map_err(err)?,
    );
    Ok((recipe, lineage))
}

fn existing<'a>(route: &'a Route, slot: Slot, recipe: &str) -> Option<&'a str> {
    route
        .manual_view_prompts
        .get(&slot.key())?
        .iter()
        .find(|r| r.recipe_sha256 == recipe)
        .map(|r| r.prompt.as_str())
}

fn depth_style(bytes: &[u8]) -> R<PromptReference> {
    if image::guess_format(bytes).ok() != Some(image::ImageFormat::Png)
        || digest(bytes) != DEPTH_STYLE_SHA
    {
        return Err("The bundled depth-style example failed verification.".into());
    }
    Ok(PromptReference {
        role: "depth-style-example",
        slot_id: None,
        sha256: DEPTH_STYLE_SHA.into(),
        mime: "image/png",
        bytes: bytes.len() as u64,
        local_path: PathBuf::new(),
        local_name: None,
    })
}

fn paired_color(slot: Slot) -> R<Slot> {
    let Slot::View(part, face, true) = slot else {
        return Err("Choose an exact native depth view slot.".into());
    };
    Ok(Slot::View(part, face, false))
}

fn depth_pair(scope: &Scope, route: &Route, slot: Slot) -> R<Option<PromptReference>> {
    let paired = paired_color(slot)?;
    let Some(a) = route.get(paired) else {
        return Ok(None);
    };
    reference(
        scope.root,
        &a.path(&scope.folder),
        mime(&a.extension).ok_or("Unsupported paired color image format.")?,
        &a.sha256,
        Some(a.bytes),
        "pending-current-color-view",
        Some(paired.key()),
        &mut 0,
    )
    .map(Some)
}

fn depth_recipe(
    project: &str,
    card: &str,
    slot: Slot,
    source: &[String],
    paired: &PromptReference,
    style: &PromptReference,
) -> R<(String, String)> {
    let recipe = digest(
        &serde_json::to_vec(&json!({
            "definitionVersion":1,"id":card,"slot":slot.key(),"purpose":"depth",
            "sourceBinding":source,"pairedCurrentColor":paired,
            "styleExampleId":DEPTH_STYLE_ID,"styleExample":style,
        }))
        .map_err(err)?,
    );
    let lineage = digest(
        &serde_json::to_vec(&json!({"project":project,"recipeSha256":recipe})).map_err(err)?,
    );
    Ok((recipe, lineage))
}

fn active_views(route: &Route) -> R<()> {
    if route.completed != 1 {
        return Err(
            "Open the active Color and depth views stage before preparing view prompts.".into(),
        );
    }
    Ok(())
}

/// A visible saved prompt bound to its exact view slot and project lineage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct VisibleViewPrompt {
    pub slot: Slot,
    lineage: String,
    pub text: String,
}

#[derive(Default)]
pub(crate) struct VisibleViewPrompts {
    pub current: Vec<VisibleViewPrompt>,
    pub stale: Vec<Slot>,
}

/// A draft's exact target, including an explicit empty starting state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ViewPromptEdit {
    pub slot: Slot,
    pub original: Option<String>,
    scope: ViewPromptScope,
    lineage: String,
}

/// Local file attachment handoff; paths never cross the MCP interface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DepthReferenceFiles {
    pub directory: PathBuf,
    pub color: PathBuf,
    pub style: PathBuf,
}

/// Ordered local references for the exact image recipe, never serialized.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LocalReferenceFiles {
    pub directory: PathBuf,
    pub files: Vec<(String, PathBuf)>,
    pub lineage: String,
}

struct TexturePackageSpec<'a> {
    directory: PathBuf,
    inputs: TexturePromptInputs,
    lineage: String,
    members: [(String, &'a Artifact); 3],
}

#[derive(Serialize)]
pub(super) struct LocalPackageInspection {
    status: &'static str,
    lineage: String,
}

fn open_texture_member(root: &Path, path: &Path, a: &Artifact) -> R<File> {
    let relative = path.strip_prefix(root).map_err(err)?;
    let file = projects::open_regular_member(root, relative)
        .map_err(|_| "A group package file is missing or unsafe.")?;
    if file.metadata().map_err(err)?.len() != a.bytes {
        return Err("A group package file changed size.".into());
    }
    Ok(file)
}

fn check_texture_member(root: &Path, path: &Path, a: &Artifact) -> R<fs::Metadata> {
    let file = open_texture_member(root, path, a)?;
    let stamp = file.metadata().map_err(err)?;
    if projects::stream(file, io::sink(), a.bytes)?.1 != a.sha256 {
        return Err("A group package file checksum changed.".into());
    }
    Ok(stamp)
}

fn verify_texture_directory(
    root: &Path,
    directory: &Path,
    members: &[(String, &Artifact); 3],
) -> R<()> {
    checked_attachment_folder(root, directory, false)?;
    let before = fs::symlink_metadata(directory).map_err(err)?;
    let list_matches = || -> R<bool> {
        let mut count = 0;
        for entry in fs::read_dir(directory).map_err(err)? {
            let name = entry.map_err(err)?.file_name();
            if !members
                .iter()
                .any(|(expected, _)| name == std::ffi::OsStr::new(expected))
            {
                return Ok(false);
            }
            count += 1;
            if count > members.len() {
                return Ok(false);
            }
        }
        Ok(count == members.len())
    };
    if !list_matches()? {
        return Err("The group package folder does not have the exact expected files.".into());
    }
    let stamps = members
        .iter()
        .map(|(name, a)| check_texture_member(root, &directory.join(name), a))
        .collect::<R<Vec<_>>>()?;
    for ((name, a), before) in members.iter().zip(stamps) {
        let after = open_texture_member(root, &directory.join(name), a)?
            .metadata()
            .map_err(err)?;
        if !same_object(&before, &after) {
            return Err("A group package file changed during verification.".into());
        }
    }
    checked_attachment_folder(root, directory, false)?;
    let after = fs::symlink_metadata(directory).map_err(err)?;
    if !same_object(&before, &after) || !list_matches()? {
        return Err("The group package folder changed during verification.".into());
    }
    Ok(())
}

struct ReferenceAttachment<'a> {
    name: String,
    reference: &'a PromptReference,
    embedded: Option<&'a [u8]>,
}

fn local_attachments<'a>(
    references: impl Iterator<Item = &'a PromptReference>,
) -> R<Vec<ReferenceAttachment<'a>>> {
    references
        .enumerate()
        .map(|(index, reference)| {
            let extension = match reference.mime {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                _ => return Err("Unsupported manual image reference format.".into()),
            };
            let role = reference
                .slot_id
                .as_deref()
                .unwrap_or("original-source-art");
            Ok(ReferenceAttachment {
                name: format!(
                    "{:02}-{role}-{}.{extension}",
                    index + 1,
                    &reference.sha256[..16]
                ),
                reference,
                embedded: None,
            })
        })
        .collect()
}

fn prepare_reference_folder(
    scope: &Scope,
    slot: Slot,
    lineage: &str,
    attachments: &[ReferenceAttachment<'_>],
    current: impl Fn() -> R<()>,
) -> R<PathBuf> {
    let parent = scope.folder.join("manual-references");
    checked_attachment_folder(scope.root, &scope.folder, false)?;
    checked_attachment_folder(scope.root, &parent, true)?;
    let directory = parent.join(format!("{}-{lineage}", slot.key()));
    let verify = |directory: &Path| -> R<()> {
        checked_attachment_folder(scope.root, directory, false)?;
        if directory.read_dir().map_err(err)?.count() != attachments.len() {
            return Err("The exact reference folder was changed; no files were replaced.".into());
        }
        for attachment in attachments {
            reference_bytes(
                scope.root,
                &directory.join(&attachment.name),
                attachment.reference,
            )?;
        }
        Ok(())
    };
    let rel = directory.strip_prefix(scope.root).map_err(err)?;
    if projects::checked(scope.root, rel)?.is_some() {
        verify(&directory)?;
        current()?;
        return Ok(directory);
    }
    let temp = tempfile::Builder::new()
        .prefix(".preparing-references-")
        .tempdir_in(&parent)
        .map_err(err)?;
    for attachment in attachments {
        let owned;
        let bytes = if let Some(embedded) = attachment.embedded {
            embedded
        } else {
            owned = reference_bytes(
                scope.root,
                &attachment.reference.local_path,
                attachment.reference,
            )?;
            &owned
        };
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(temp.path().join(&attachment.name))
            .map_err(err)?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(err)?;
    }
    verify(temp.path())?;
    sync_dir(temp.path());
    current()?;
    checked_attachment_folder(scope.root, &parent, false)?;
    publish_reference_folder(temp.path(), &directory).map_err(err)?;
    sync_dir(&parent);
    Ok(directory)
}

fn reference_bytes(root: &Path, path: &Path, expected: &PromptReference) -> R<Vec<u8>> {
    let member = path
        .strip_prefix(root)
        .map_err(|_| "Invalid reference scope.")?;
    let file = projects::open_regular_member(root, member)?;
    let stamp = file.metadata().map_err(err)?;
    if stamp.len() != expected.bytes || expected.bytes > MAX_IMAGE {
        return Err("The reference file changed size.".into());
    }
    let mut bytes = Vec::with_capacity(expected.bytes as usize);
    file.take(expected.bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    let after = projects::open_regular_member(root, member)?
        .metadata()
        .map_err(err)?;
    if bytes.len() != expected.bytes as usize
        || digest(&bytes) != expected.sha256
        || !same_object(&stamp, &after)
    {
        return Err("The reference file changed during verification.".into());
    }
    Ok(bytes)
}

fn checked_attachment_folder(root: &Path, directory: &Path, create: bool) -> R<()> {
    let rel = directory
        .strip_prefix(root)
        .map_err(|_| "Invalid reference folder.")?;
    let entry = projects::checked(root, rel)?;
    if entry.is_none() && create {
        match fs::create_dir(directory) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(err(e)),
        }
    }
    if !projects::checked(root, rel)?.is_some_and(|m| m.is_dir())
        || directory.canonicalize().map_err(err)? != directory
    {
        return Err("The local reference folder is not a safe project directory.".into());
    }
    Ok(())
}

/// Atomically expose the complete set, never replace an existing destination.
#[cfg(target_os = "linux")]
pub(crate) fn publish_reference_folder(from: &Path, to: &Path) -> io::Result<()> {
    publish_linux(from, to, None)
}

pub(crate) fn publish_reference_folder_checked(
    from: &Path,
    to: &Path,
    expected_parent: &fs::Metadata,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        publish_linux(from, to, Some(expected_parent))
    }
    #[cfg(not(target_os = "linux"))]
    {
        if from.parent() != to.parent() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let parent = fs::symlink_metadata(from.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        if !projects::ordinary(&parent)
            || !parent.is_dir()
            || !same_object(expected_parent, &parent)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        publish_reference_folder(from, to)
    }
}

#[cfg(target_os = "linux")]
fn publish_linux(from: &Path, to: &Path, expected_parent: Option<&fs::Metadata>) -> io::Result<()> {
    use std::os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };
    let parent = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(from.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    if let Some(expected) = expected_parent
        && !same_object(expected, &parent.metadata()?)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let a = std::ffi::CString::new(
        from.file_name()
            .ok_or(io::ErrorKind::InvalidInput)?
            .as_bytes(),
    )?;
    let b = std::ffi::CString::new(
        to.file_name()
            .ok_or(io::ErrorKind::InvalidInput)?
            .as_bytes(),
    )?;
    if from.parent() != to.parent() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if unsafe {
        libc::renameat2(
            parent.as_raw_fd(),
            a.as_ptr(),
            parent.as_raw_fd(),
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn publish_reference_folder(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let a = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let b = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn publish_reference_folder(from: &Path, to: &Path) -> io::Result<()> {
    // The Windows directory rename fails if the destination directory exists.
    fs::rename(from, to)
}

/// Immutable scope captured by the desktop when it opens or refreshes Views.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ViewPromptScope {
    pub root: PathBuf,
    pub project: String,
    pub card: String,
    pub revision: u64,
    pub source: Vec<String>,
    pub texture_group: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ColorTurnFile {
    pub(super) member: PathBuf,
    pub(super) target: String,
    pub(super) sha256: String,
    pub(super) bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ColorTurnContext {
    scope: ViewPromptScope,
    slot: Slot,
    pub(super) description: Value,
    pub(super) files: Vec<ColorTurnFile>,
}
impl ColorTurnContext {
    pub(super) fn recheck(&self) -> R<()> {
        if self.scope.color_turn_context(self.slot)? != *self {
            return Err("The exact Color slot or its context changed. No result was applied.".into());
        }
        Ok(())
    }
}

pub(super) struct DepthTurnContext {
    scope: ViewPromptScope,
    slot: Slot,
    pub(super) description: Value,
    pub(super) parent: ColorTurnFile,
    pub(super) style: &'static [u8],
    reads: projects::DeliveryReads,
}

pub(crate) fn has_depth_prompt_parent(route: &Route, slot: Slot) -> bool {
    paired_color(slot).is_ok_and(|color| route.get(color).is_some())
}

impl DepthTurnContext {
    pub(super) fn recheck(&self) -> R<()> {
        self.reads.recheck(&self.scope.root)?;
        let current = self.scope.depth_turn_context(self.slot)?;
        if self.description != current.description || self.parent != current.parent {
            return Err("The exact Depth slot or paired Color changed. No result was applied.".into());
        }
        Ok(())
    }
}

pub(super) struct TextureTurnContext {
    pub(super) description: Value,
    pub(super) files: Vec<ColorTurnFile>,
    root: PathBuf,
    reads: projects::DeliveryReads,
}

impl TextureTurnContext {
    pub(super) fn recheck(&self) -> R<()> {
        self.reads.recheck(&self.root)
            .map_err(|_| "The selected texture group, route or references changed.".to_owned())
    }
}

impl ViewPromptScope {
    pub(super) fn scope(&self) -> R<Scope<'_>> {
        Scope::new(
            &self.root,
            &self.project,
            &self.project,
            &self.card,
            self.revision,
            &self.source,
        )
    }

    pub(super) fn verify_source_art(&self, scope: &Scope) -> R<()> {
        let mut total = 0;
        verified_originals(scope, &self.card, &self.source, &mut total, false).map(|_| ())
    }

    pub(crate) fn visible(&self) -> R<VisibleViewPrompts> {
        let scope = self.scope()?;
        let route = scope.load()?;
        if let Some(group) = self.texture_group.as_deref() {
            let mut visible = VisibleViewPrompts::default();
            let index = route
                .group_run()
                .filter(|_| route.completed == 8)
                .and_then(|run| run.groups.iter().position(|g| g.id == group))
                .ok_or("Open an exact active texture group before reading prompts.")?
                as u8;
            let slots: Vec<_> = [Face::Front, Face::Back]
                .into_iter()
                .map(|face| Slot::Texture(index, face))
                .filter(|slot| route.manual_view_prompts.contains_key(&slot.key()))
                .collect();
            if !slots.is_empty() {
                let inputs = texture_inputs(&scope, &self.card, &route, &self.source, group);
                for slot in slots {
                    let live = inputs
                        .as_ref()
                        .ok()
                        .and_then(|inputs| inputs.recipe(&self.project, &self.card, slot).ok())
                        .and_then(|(recipe, lineage)| {
                            existing(&route, slot, &recipe).map(|text| VisibleViewPrompt {
                                slot,
                                lineage,
                                text: text.to_owned(),
                            })
                        });
                    if let Some(live) = live {
                        visible.current.push(live);
                    } else {
                        visible.stale.push(slot);
                    }
                }
            }
            if scope.load()? != route {
                return Err("The production revision changed during prompt verification.".into());
            }
            return Ok(visible);
        }
        active_views(&route)?;
        let mut visible = VisibleViewPrompts::default();
        let saved_slots: Vec<_> = route
            .stage_slots(1)
            .into_iter()
            .filter(|slot| {
                matches!(slot, Slot::View(..))
                    && route.manual_view_prompts.contains_key(&slot.key())
            })
            .collect();
        let color = saved_slots
            .iter()
            .any(|slot| matches!(slot, Slot::View(.., false)));
        let depth = saved_slots
            .iter()
            .any(|slot| matches!(slot, Slot::View(.., true)));
        if saved_slots.is_empty() {
            return Ok(visible);
        }
        let inputs = if color {
            match load_inputs(&scope, &self.card, &route, &self.source) {
                Ok(inputs) => Some(inputs),
                Err(err) if !depth => return Err(err),
                // Unverified color context must not hide independent depth rows.
                Err(_) => None,
            }
        } else {
            None
        };
        let style = if depth {
            depth_style(DEPTH_STYLE).ok()
        } else {
            None
        };
        for slot in saved_slots {
            let identity = match slot {
                Slot::View(.., false) => inputs
                    .as_ref()
                    .map(|inputs| recipe(&self.project, &self.card, slot, inputs))
                    .transpose()?,
                Slot::View(.., true) => match (style.as_ref(), depth_pair(&scope, &route, slot)) {
                    (Some(style), Ok(Some(pair))) => Some(depth_recipe(
                        &self.project,
                        &self.card,
                        slot,
                        &self.source,
                        &pair,
                        style,
                    )?),
                    _ => None,
                },
                _ => None,
            };
            let Some((recipe, lineage)) = identity else {
                visible.stale.push(slot);
                continue;
            };
            if let Some(text) = existing(&route, slot, &recipe) {
                visible.current.push(VisibleViewPrompt {
                    slot,
                    lineage,
                    text: text.into(),
                });
            } else {
                visible.stale.push(slot);
            }
        }
        if scope.load()? != route {
            return Err("The production revision changed during prompt verification.".into());
        }
        if let Some(inputs) = inputs.as_ref() {
            inputs.check_plan(scope.root)?;
        }
        Ok(visible)
    }

    pub(crate) fn prepare_depth_reference_files(
        &self,
        slot: Slot,
    ) -> R<(DepthReferenceFiles, (File, File))> {
        let paired_slot = paired_color(slot)?;
        let scope = self.scope()?;
        let route = scope.load()?;
        let guards = scope.lock_for_commit(&route)?;
        active_views(&route)?;
        if !route.stage_slots(1).contains(&slot) {
            return Err("This depth slot is not active.".into());
        }
        let pair = depth_pair(&scope, &route, slot)?
            .ok_or("Import the matching color view before preparing its depth references.")?;
        let style = depth_style(DEPTH_STYLE)?;
        let (_, lineage) =
            depth_recipe(&self.project, &self.card, slot, &self.source, &pair, &style)?;
        let extension = pair
            .local_path
            .extension()
            .and_then(|e| e.to_str())
            .ok_or("The matching color view has no extension.")?;
        let attachments = [
            ReferenceAttachment {
                name: format!("{}-{}.{}", paired_slot.key(), &pair.sha256[..16], extension),
                reference: &pair,
                embedded: None,
            },
            ReferenceAttachment {
                name: format!("depth-style-example-{}.png", &style.sha256[..16]),
                reference: &style,
                embedded: Some(DEPTH_STYLE),
            },
        ];
        let directory = prepare_reference_folder(&scope, slot, &lineage, &attachments, || {
            if scope.load()? != route || depth_pair(&scope, &route, slot)?.as_ref() != Some(&pair) {
                return Err("The paired color view or production revision changed.".into());
            }
            Ok(())
        })?;
        Ok((
            DepthReferenceFiles {
                color: directory.join(&attachments[0].name),
                style: directory.join(&attachments[1].name),
                directory,
            },
            guards,
        ))
    }

    pub(super) fn depth_turn_context(&self, slot: Slot) -> R<DepthTurnContext> {
        let Slot::View(part, face, true) = slot else {
            return Err("Choose one exact Depth slot.".into());
        };
        if self.texture_group.is_some() {
            return Err("A texture group is not an active Depth view.".into());
        }
        let scope = self.scope()?;
        let ((description, parent), reads) = projects::capture_delivery_reads(scope.root, || {
            let route = scope.load()?;
            active_views(&route)?;
            if !route.stage_slots(1).contains(&slot) || route.get(slot).is_some() {
                return Err("Choose an empty Depth slot. Existing images use separate review.".into());
            }
            let pair = depth_pair(&scope, &route, slot)?
                .ok_or("Import the matching Color view before asking for a Depth prompt.")?;
            let style = depth_style(DEPTH_STYLE)?;
            let (recipe, lineage) =
                depth_recipe(&self.project, &self.card, slot, &self.source, &pair, &style)?;
            let member = pair.local_path.strip_prefix(scope.root)
                .map_err(|_| "Invalid paired Color scope.")?.to_owned();
            let extension = member.extension().and_then(|e| e.to_str())
                .ok_or("The matching Color view has no extension.")?;
            let target = format!("artwork/01-matching-color.{extension}");
            let mut first = serde_json::to_value(&pair).map_err(err)?;
            first["file"] = json!(target);
            let mut second = serde_json::to_value(&style).map_err(err)?;
            second["file"] = json!("artwork/02-depth-style-example.png");
            let description = json!({
                "slotId":slot.key(),"part":part.key(),"view":face.key(),"purpose":"depth",
                "recipeSha256":recipe,"lineageHash":lineage,"state":"empty",
                "savedPrompt":existing(&route,slot,&recipe),"bundledStyleId":DEPTH_STYLE_ID,
                "references":[first,second]
            });
            if scope.load()? != route {
                return Err("The production revision changed during Depth context preparation.".into());
            }
            Ok((description, ColorTurnFile{member,target,sha256:pair.sha256,bytes:pair.bytes}))
        })?;
        reads.recheck(scope.root)?;
        Ok(DepthTurnContext{scope:self.clone(),slot,description,parent,style:DEPTH_STYLE,reads})
    }

    pub(super) fn texture_turn_context(&self, slot: Slot) -> R<TextureTurnContext> {
        self.texture_context_for_slot(slot, false)
    }

    pub(super) fn saved_texture_replay_context(&self, slot: Slot) -> R<TextureTurnContext> {
        self.texture_context_for_slot(slot, true)
    }

    fn texture_context_for_slot(&self, slot: Slot, replay: bool) -> R<TextureTurnContext> {
        let Slot::Texture(_, face @ (Face::Front | Face::Back)) = slot else {
            return Err("Choose one exact front or back texture reference slot.".into());
        };
        let group = self.texture_group.as_deref().ok_or("Choose an exact current texture group.")?;
        let scope = self.scope()?;
        let ((description, files), reads) = projects::capture_delivery_reads(scope.root, || {
            let route = scope.load()?;
            let inputs = texture_inputs(&scope, &self.card, &route, &self.source, group)?;
            let (recipe, lineage) = inputs.recipe(&self.project, &self.card, slot)?;
            if replay {
                if route.get(slot).is_none() || route.texture_accepted(slot) {
                    return Err("The saved texture reference is no longer pending.".into());
                }
            } else if route.get(slot).is_some() {
                return Err("Choose an empty texture reference slot. Existing images use separate review.".into());
            }
            let mut files = Vec::new();
            let mut rows = Vec::new();
            for row in local_attachments(inputs.references.iter())? {
                let r = row.reference;
                let file = format!("artwork/{}", row.name);
                let member = r.local_path.strip_prefix(scope.root)
                    .map_err(|_| "Invalid texture reference scope.")?;
                let mut item = serde_json::to_value(r).map_err(err)?;
                item["file"] = json!(file);
                rows.push(item);
                files.push(ColorTurnFile {member:member.to_owned(),target:file,sha256:r.sha256.clone(),bytes:r.bytes});
            }
            let description = json!({
                "slotId":slot.key(),"groupId":inputs.group_id,"part":inputs.part.key(),"view":face.key(),
                "purpose":"texture-reference","state":if replay {"occupied"} else {"empty"},"recipeSha256":recipe,"lineageHash":lineage,
                "partitionManifestSha256":inputs.manifest_sha,"groupGeometrySha256":inputs.model_sha,
                "savedPrompt":existing(&route,slot,&recipe),"references":rows
            });
            if scope.load()? != route {
                return Err("The production revision changed during texture context preparation.".into());
            }
            Ok((description,files))
        })?;
        let context = TextureTurnContext{description,files,root:self.root.clone(),reads};
        context.recheck()?;
        Ok(context)
    }

    pub(super) fn color_turn_context(&self, slot: Slot) -> R<ColorTurnContext> {
        let Slot::View(part, face, false)=slot else {
            return Err("Choose one exact Color slot, not a Depth reference.".into());
        };
        if self.texture_group.is_some() {
            return Err("A texture group is not an active Color view.".into());
        }
        let scope=self.scope()?;
        let route=scope.load()?;
        active_views(&route)?;
        if !route.stage_slots(1).contains(&slot) || route.get(slot).is_some() {
            return Err("Choose an empty Color slot. Existing images use separate review and correction.".into());
        }
        let inputs=load_inputs(&scope,&self.card,&route,&self.source)?;
        let (recipe,lineage)=recipe(&self.project,&self.card,slot,&inputs)?;
        let refs=local_attachments(inputs.originals.iter().chain(inputs.anchor_for(part,&slot.key())))?;
        let mut files=Vec::new();
        let mut rows=Vec::new();
        for row in refs {
            let r=row.reference;
            let file=format!("artwork/{}",row.name);
            let member=r.local_path.strip_prefix(scope.root).map_err(|_|"Invalid Color artwork scope.")?;
            let mut item=serde_json::to_value(r).map_err(err)?;
            item["file"]=json!(file);
            rows.push(item);
            files.push(ColorTurnFile {member:member.to_owned(),target:file,sha256:r.sha256.clone(),bytes:r.bytes});
        }
        let mode=inputs.hair_for(slot);
        let description=json!({
            "slotId":slot.key(),"part":part.key(),"view":face.key(),"purpose":"color",
            "recipeSha256":recipe,"lineageHash":lineage,"state":"empty",
            "savedPrompt":existing(&route,slot,&recipe),
            "referencePlan":inputs.plan.as_ref().map(Guidance::quoted),
            "headHairMode":mode,"headHairGuidance":mode.map(|value|value.guidance()),
            "references":rows
        });
        if scope.load()?!=route {return Err("The production revision changed during Color context preparation.".into());}
        inputs.check_plan(scope.root)?;
        Ok(ColorTurnContext{scope:self.clone(),slot,description,files})
    }

    pub(crate) fn prepare_color_reference_files(
        &self,
        slot: Slot,
        expected_lineage: Option<&str>,
    ) -> R<(LocalReferenceFiles, (File, File))> {
        let Slot::View(part, _, false) = slot else {
            return Err("Choose an exact native color view slot.".into());
        };
        let scope = self.scope()?;
        let route = scope.load()?;
        let guards = scope.lock_for_commit(&route)?;
        if !route.stage_slots(1).contains(&slot) {
            return Err("This color slot is not active.".into());
        }
        let inputs = load_inputs(&scope, &self.card, &route, &self.source)?;
        let (_, lineage) = recipe(&self.project, &self.card, slot, &inputs)?;
        if expected_lineage.is_some_and(|expected| expected != lineage) {
            return Err("The exact reference set changed. Reopen the reference list.".into());
        }
        let anchor = inputs.anchor_for(part, &slot.key());
        let references = inputs.originals.iter().chain(anchor);
        let attachments = local_attachments(references)?;
        let directory = prepare_reference_folder(&scope, slot, &lineage, &attachments, || {
            if scope.load()? != route {
                return Err(
                    "The production revision changed during reference verification.".into(),
                );
            }
            let current = load_inputs(&scope, &self.card, &route, &self.source)?;
            if current.originals != inputs.originals
                || current.anchor_for(part, &slot.key()) != anchor
                || current.plan.as_ref().map(Guidance::pin) != inputs.plan.as_ref().map(Guidance::pin)
            {
                return Err("The exact color references changed during verification.".into());
            }
            inputs.check_plan(scope.root)?;
            current.check_plan(scope.root)

        })?;
        let files = attachments
            .iter()
            .map(|attachment| {
                let r = attachment.reference;
                let label = match r.slot_id.as_deref() {
                    Some(id) => format!("Color anchor · {id}"),
                    None => r
                        .local_name
                        .clone()
                        .unwrap_or_else(|| attachment.name.clone()),
                };
                (label, directory.join(&attachment.name))
            })
            .collect();
        Ok((
            LocalReferenceFiles {
                directory,
                files,
                lineage,
            },
            guards,
        ))
    }

    /// Native equivalent of the legacy materialized delivery folder for one
    /// group. Its name is derived from provenance, not the latest route
    /// revision, so unrelated reviews and ordinary restarts can reuse it.
    pub(crate) fn prepare_texture_group_package(
        &self,
        index: u8,
        partition: &str,
        expected_lineage: Option<&str>,
    ) -> R<(LocalReferenceFiles, (File, File))> {
        self.prepare_texture_group_package_with(index, partition, expected_lineage, || Ok(()))
    }

    pub(super) fn prepare_texture_group_package_with(
        &self,
        index: u8,
        partition: &str,
        expected_lineage: Option<&str>,
        recheck_binding: impl Fn() -> R<()>,
    ) -> R<(LocalReferenceFiles, (File, File))> {
        let group_id = self
            .texture_group
            .as_deref()
            .ok_or("Choose an exact texture group.")?;
        let scope = self.scope()?;
        let route = scope.load()?;
        let guards = scope.lock_for_commit(&route)?;
        let files = self.texture_group_files(
            &scope,
            &route,
            index,
            group_id,
            partition,
            expected_lineage,
            expected_lineage.is_some(),
            recheck_binding,
        )?;
        Ok((files, guards))
    }

    fn texture_package_spec<'a>(
        &self,
        scope: &Scope,
        route: &'a Route,
        index: u8,
        group_id: &str,
        partition: &str,
    ) -> R<TexturePackageSpec<'a>> {
        let run = route
            .group_run()
            .filter(|r| r.manifest.sha256 == partition)
            .ok_or("The active texture partition changed. Reopen this stage.")?;
        let group = run
            .groups
            .get(index as usize)
            .filter(|g| g.id == group_id)
            .ok_or("The exact texture group changed. Reopen this stage.")?;
        let faces = [
            Slot::Texture(index, Face::Front),
            Slot::Texture(index, Face::Back),
        ];
        let get = |slot| {
            route
                .get(slot)
                .filter(|_| route.texture_accepted(slot))
                .ok_or_else(|| {
                    format!(
                        "Accept {} before preparing the group package.",
                        route.slot_label(slot)
                    )
                })
        };
        let front = get(faces[0])?;
        let back = get(faces[1])?;
        let inputs = texture_inputs(scope, &self.card, route, &self.source, group_id)?;
        let lineage = digest(
            &serde_json::to_vec(&json!({
                "format": 1, "project": self.project, "character": self.card,
                "partition": partition, "group": group_id, "index": index,
                "recipe": inputs.recipe(&self.project, &self.card, faces[0])?.1,
                "model": group.model.sha256,
                "images": [(route.items[&faces[0].key()].len() - 1, &front.sha256),
                           (route.items[&faces[1].key()].len() - 1, &back.sha256)],
            }))
            .map_err(err)?,
        );
        let members = [
            (format!("{group_id}.fbx"), &group.model),
            (format!("front-paint-reference.{}", front.extension), front),
            (format!("back-paint-reference.{}", back.extension), back),
        ];
        let directory = scope
            .folder
            .join("texture-handoffs")
            .join(format!("{group_id}-{lineage}"));
        Ok(TexturePackageSpec {
            directory,
            inputs,
            lineage,
            members,
        })
    }

    fn texture_group_files(
        &self,
        scope: &Scope,
        route: &Route,
        index: u8,
        group_id: &str,
        partition: &str,
        expected_lineage: Option<&str>,
        verify_only: bool,
        recheck_binding: impl Fn() -> R<()>,
    ) -> R<LocalReferenceFiles> {
        let TexturePackageSpec {
            directory,
            inputs,
            lineage,
            members,
        } = self.texture_package_spec(scope, route, index, group_id, partition)?;
        if expected_lineage.is_some_and(|l| l != lineage) {
            return Err("The accepted pair changed. Prepare this group again.".into());
        }
        let check =
            |path: &Path, a: &Artifact| check_texture_member(scope.root, path, a).map(|_| ());
        let verify_sources = || -> R<()> {
            if &scope.load()? != route
                || texture_inputs(scope, &self.card, route, &self.source, group_id)? != inputs
            {
                return Err("The group inputs changed during package preparation.".into());
            }
            for (_, a) in &members {
                check(&a.path(&scope.folder), a)?;
            }
            recheck_binding()
        };
        let verify_directory =
            |directory: &Path| verify_texture_directory(scope.root, directory, &members);
        // Verify all inputs before creating any directory, including on reuse.
        for (_, a) in &members {
            check(&a.path(&scope.folder), a)?;
        }
        recheck_binding()?;
        let parent = directory.parent().ok_or("Missing group package parent.")?;
        let rel = directory.strip_prefix(scope.root).map_err(err)?;
        if projects::checked(scope.root, rel)?.is_some() {
            verify_directory(&directory)?;
            verify_sources()?;
        } else {
            if verify_only {
                return Err("This group package is missing. Prepare it again.".into());
            }
            checked_attachment_folder(scope.root, &parent, true)?;
            let temp = tempfile::Builder::new()
                .prefix(".preparing-texture-")
                .tempdir_in(&parent)
                .map_err(err)?;
            for (name, a) in &members {
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(temp.path().join(name))
                    .map_err(err)?;
                if io::copy(
                    &mut open_texture_member(scope.root, &a.path(&scope.folder), a)?
                        .take(a.bytes + 1),
                    &mut out,
                )
                .map_err(err)?
                    != a.bytes
                {
                    return Err("A source file changed during the package copy.".into());
                }
                out.sync_all().map_err(err)?;
            }
            verify_directory(temp.path())?;
            sync_dir(temp.path());
            verify_sources()?;
            checked_attachment_folder(scope.root, &parent, false)?;
            publish_reference_folder(temp.path(), &directory).map_err(err)?;
            sync_dir(&parent);
        }
        let files = members
            .into_iter()
            .map(|(name, _)| (name.clone(), directory.join(name)))
            .collect();
        Ok(LocalReferenceFiles {
            directory,
            files,
            lineage,
        })
    }

    /// Reconstruct and verify the one current local package without entering
    /// the package-creation path or opening any prior lineage's directory.
    pub(super) fn inspect_texture_package(
        &self,
        route: &Route,
        index: u8,
        group: &str,
        partition: &str,
    ) -> R<LocalPackageInspection> {
        let scope = self.scope()?;
        if &scope.load()? != route {
            return Err("The production revision changed before checking the group inputs.".into());
        }
        let spec = self.texture_package_spec(&scope, route, index, group, partition)?;
        let relative = spec.directory.strip_prefix(scope.root).map_err(err)?;
        if &scope.load()? != route
            || texture_inputs(&scope, &self.card, route, &self.source, group)? != spec.inputs
        {
            return Err("The production inputs changed during local package verification.".into());
        }
        let status = match projects::checked(scope.root, relative) {
            Ok(None) => "missing",
            Ok(Some(_))
                if verify_texture_directory(scope.root, &spec.directory, &spec.members).is_ok() =>
            {
                "verified"
            }
            _ => "unverified",
        };
        Ok(LocalPackageInspection {
            status,
            lineage: spec.lineage,
        })
    }

    pub(crate) fn texture_package_status(&self) -> R<Vec<R<LocalReferenceFiles>>> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let status = self.verify_texture_packages(&scope, &route)?;
        if scope.load()? != route {
            return Err("The production revision changed. Reopen this stage.".into());
        }
        Ok(status)
    }

    fn verify_texture_packages(
        &self,
        scope: &Scope,
        route: &Route,
    ) -> R<Vec<R<LocalReferenceFiles>>> {
        let run = route
            .group_run()
            .filter(|run| route.completed == 8 && !run.groups.is_empty())
            .ok_or("Open the active texture reference stage.")?;
        Ok(run
            .groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                self.texture_group_files(
                    scope,
                    route,
                    index as u8,
                    &group.id,
                    &run.manifest.sha256,
                    None,
                    true,
                    || Ok(()),
                )
                .map_err(|err| format!("{}: {err}", group.name))
            })
            .collect())
    }

    pub(crate) fn continue_after_texture_packages(&self) -> R<Route> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let _guards = scope.lock_for_commit(&route)?;
        route.verify_partition(&scope.folder)?;
        for package in self.verify_texture_packages(&scope, &route)? {
            package?;
        }
        if scope.load()? != route {
            return Err("The production revision changed. Reopen this stage.".into());
        }
        let mut next = route;
        next.completed = 9;
        next.save(&scope.folder)?;
        Ok(next)
    }

    pub(crate) fn prepare_texture_reference_files(
        &self,
        slot: Slot,
        expected_lineage: Option<&str>,
    ) -> R<(LocalReferenceFiles, (File, File))> {
        let group = self
            .texture_group
            .as_deref()
            .ok_or("Choose an exact texture group.")?;
        let scope = self.scope()?;
        let route = scope.load()?;
        let guards = scope.lock_for_commit(&route)?;
        if !matches!(slot, Slot::Texture(..)) || !route.stage_slots(8).contains(&slot) {
            return Err("Choose an exact native texture reference slot.".into());
        }
        let inputs = texture_inputs(&scope, &self.card, &route, &self.source, group)?;
        let (_, lineage) = inputs.recipe(&self.project, &self.card, slot)?;
        if expected_lineage.is_some_and(|expected| expected != lineage) {
            return Err("The exact reference set changed. Reopen the reference list.".into());
        }
        let attachments = local_attachments(inputs.references.iter())?;
        let directory = prepare_reference_folder(&scope, slot, &lineage, &attachments, || {
            if scope.load()? != route {
                return Err(
                    "The production revision changed during reference verification.".into(),
                );
            }
            let current = texture_inputs(&scope, &self.card, &route, &self.source, group)?;
            if current != inputs {
                return Err("The exact texture references changed during verification.".into());
            }
            Ok(())
        })?;
        let files = attachments
            .iter()
            .map(|attachment| {
                let reference = attachment.reference;
                let label = match (reference.role, reference.slot_id.as_deref()) {
                    ("mesh-projection-guide", Some(id)) => format!("Mesh guide · {id}"),
                    ("accepted-color-reference", Some(id)) => format!("Accepted color · {id}"),
                    _ => reference
                        .local_name
                        .clone()
                        .unwrap_or_else(|| attachment.name.clone()),
                };
                (label, directory.join(&attachment.name))
            })
            .collect();
        Ok((
            LocalReferenceFiles {
                directory,
                files,
                lineage,
            },
            guards,
        ))
    }

    pub(super) fn checked_identity(
        &self, scope: &Scope, route: &Route, slot: Slot,
    ) -> R<(String, String)> {
        let (recipe, lineage, inputs) = self.checked_identity_pinned(scope, route, slot)?;
        if let Some(inputs) = inputs { inputs.check_plan(scope.root)?; }
        Ok((recipe, lineage))
    }

    fn checked_identity_pinned(
        &self, scope: &Scope, route: &Route, slot: Slot,
    ) -> R<(String, String, Option<PromptInputs>)> {
        if let Some(group) = self.texture_group.as_deref() {
            if !matches!(slot, Slot::Texture(..)) || !route.stage_slots(8).contains(&slot) {
                return Err("Choose an exact native texture reference slot.".into());
            }
            let inputs = texture_inputs(scope, &self.card, route, &self.source, group)?;
            let (recipe, lineage) = inputs.recipe(&self.project, &self.card, slot)?;
            return Ok((recipe, lineage, None));
        }
        active_views(route)?;
        if !route.stage_slots(1).contains(&slot) {
            return Err("Choose an exact native view slot.".into());
        }
        match slot {
            Slot::View(.., false) => {
                let inputs = load_inputs(scope, &self.card, route, &self.source)?;
                let (recipe, lineage) = recipe(&self.project, &self.card, slot, &inputs)?;
                Ok((recipe, lineage, Some(inputs)))
            }
            Slot::View(.., true) => {
                let style = depth_style(DEPTH_STYLE)?;
                let pair = depth_pair(scope, route, slot)?.ok_or(
                    "The matching color view is missing. Import it before using this depth prompt.",
                )?;
                let (recipe, lineage) = depth_recipe(&self.project, &self.card, slot, &self.source, &pair, &style)?;
                Ok((recipe, lineage, None))
            }
            _ => return Err("Choose an exact native view slot.".into()),
        }
    }

    pub(crate) fn edit_target(&self, slot: Slot) -> R<ViewPromptEdit> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let (recipe, lineage, inputs) = self.checked_identity_pinned(&scope, &route, slot)?;
        if scope.load()? != route {
            return Err("The production revision changed during prompt verification.".into());
        }
        if let Some(inputs) = inputs { inputs.check_plan(scope.root)?; }
        Ok(ViewPromptEdit {
            slot,
            original: existing(&route, slot, &recipe).map(str::to_owned),
            scope: self.clone(),
            lineage,
        })
    }

    /// Explicit local UI edit; MCP batch delivery still never overwrites text.
    pub(crate) fn save_edit(&self, target: &ViewPromptEdit, raw: &str) -> R<Route> {
        if &target.scope != self {
            return Err("The draft belongs to another production revision or character.".into());
        }
        let prompt = validate_prompt(raw)?;
        let scope = self.scope()?;
        let mut route = scope.load()?;
        let _guards = scope.lock_for_commit(&route)?;
        let (recipe, lineage, inputs) = self.checked_identity_pinned(&scope, &route, target.slot)?;
        if lineage != target.lineage
            || existing(&route, target.slot, &recipe) != target.original.as_deref()
            || scope.load()? != route
        {
            return Err(
                "The saved prompt or its references changed. Reopen this prompt to edit.".into(),
            );
        }
        if let Some(inputs) = inputs.as_ref() { inputs.check_plan(scope.root)?; }
        let records = route
            .manual_view_prompts
            .entry(target.slot.key())
            .or_default();
        if let Some(record) = records.iter_mut().find(|r| r.recipe_sha256 == recipe) {
            if record.prompt == prompt {
                return Ok(route);
            }
            if record.previous.len() == MAX_PROMPT_EDITS {
                record.previous.remove(0);
            }
            record
                .previous
                .push(std::mem::replace(&mut record.prompt, prompt.into()));
        } else {
            if records.len() >= MAX_PROMPT_HISTORY {
                return Err("This slot's reference history is full. Nothing was changed.".into());
            }
            records.push(SavedViewPrompt {
                recipe_sha256: recipe,
                prompt: prompt.into(),
                previous: Vec::new(),
            });
        }
        if let Some(inputs) = inputs { inputs.check_plan(scope.root)?; }
        route.save(&scope.folder)?;
        Ok(route)
    }

    /// Keep cooperative catalog/route writers out until the UI takes the result.
    pub(crate) fn checked_copy(&self, expected: &VisibleViewPrompt) -> R<(String, PromptCopyProof)> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let guards = scope.lock_for_commit(&route)?;
        let (recipe, lineage, inputs) = self.checked_identity_pinned(&scope, &route, expected.slot)?;
        let text = existing(&route, expected.slot, &recipe)
            .filter(|text| lineage == expected.lineage && *text == expected.text)
            .ok_or("The saved prompt or its references changed. Refresh before copying.")?;
        if scope.load()? != route {
            return Err("The production revision changed during prompt verification.".into());
        }
        let proof = PromptCopyProof { _guards: guards, inputs };
        proof.recheck(scope.root)?;
        Ok((validate_prompt(text)?.to_owned(), proof))
    }
}

#[derive(Eq, PartialEq)]
struct TexturePromptInputs {
    index: u8,
    group_id: String,
    part: Part,
    manifest_sha: String,
    model_sha: String,
    references: Vec<PromptReference>,
}

impl TexturePromptInputs {
    fn recipe(&self, project: &str, id: &str, slot: Slot) -> R<(String, String)> {
        let Slot::Texture(index, face @ (Face::Front | Face::Back)) = slot else {
            return Err("Choose a front or back texture reference slot.".into());
        };
        if index != self.index {
            return Err("The texture prompt does not belong to the requested group.".into());
        }
        let recipe = digest(
            &serde_json::to_vec(&json!({
                "definitionVersion":1,"id":id,"slot":slot.key(),"purpose":"texture-reference",
                "groupId":self.group_id,"part":self.part.key(),"face":face.key(),
                "partitionManifestSha256":self.manifest_sha,"groupGeometrySha256":self.model_sha,
                "references":self.references,
            }))
            .map_err(err)?,
        );
        let lineage = digest(
            &serde_json::to_vec(&json!({"project":project,"recipeSha256":recipe})).map_err(err)?,
        );
        Ok((recipe, lineage))
    }
}

fn verify_texture_binding(scope: &Scope, artifact: &Artifact, expected: &'static str) -> R<()> {
    // GroupRun was already validated by Route::load, including the format and size caps.
    let path = artifact.path(&scope.folder);
    let member = path.strip_prefix(scope.root).map_err(|_| expected)?;
    let file = projects::open_regular_member(scope.root, member).map_err(|_| expected)?;
    let stamp = file.metadata().map_err(|_| expected)?;
    let mut hash = Sha256::new();
    if stamp.len() != artifact.bytes
        || io::copy(&mut file.take(artifact.bytes + 1), &mut hash).map_err(|_| expected)?
            != artifact.bytes
        || format!("{:x}", hash.finalize()) != artifact.sha256
    {
        return Err(expected.into());
    }
    let current = projects::open_regular_member(scope.root, member)
        .and_then(|f| f.metadata().map_err(err))
        .map_err(|_| expected)?;
    if !same_object(&stamp, &current) {
        return Err(expected.into());
    }
    Ok(())
}

fn texture_inputs(
    scope: &Scope,
    id: &str,
    route: &Route,
    source: &[String],
    group_id: &str,
) -> R<TexturePromptInputs> {
    if route.completed != 8 {
        return Err(
            "Open the active Prepare texture references stage before preparing texture prompts."
                .into(),
        );
    }
    let run = route
        .group_run()
        .ok_or("No verified texture group partition is active.")?;
    let (index, group) = run
        .groups
        .iter()
        .enumerate()
        .find(|(_, group)| group.id == group_id)
        .ok_or("Choose an exact current texture group ID.")?;
    verify_texture_binding(
        scope,
        &run.manifest,
        "The texture partition manifest is missing or unverified.",
    )?;
    verify_texture_binding(
        scope,
        &group.model,
        "The exact group geometry is missing or unverified.",
    )?;
    let mut total = 0;
    let mut references = verified_originals(scope, id, source, &mut total, false)?;
    for (face, artifact) in [(Face::Front, &group.front), (Face::Back, &group.back)] {
        let guide = reference(
            scope.root,
            &artifact.path(&scope.folder),
            "image/png",
            &artifact.sha256,
            Some(artifact.bytes),
            "mesh-projection-guide",
            Some(format!("texture-guide-{}-{}", group.id, face.key())),
            &mut total,
        )
        .map_err(|_| {
            format!(
                "The exact {} mesh projection guide is missing or unverified.",
                face.key()
            )
        })?;
        references.push(guide);
    }
    for slot in route.stage_slots(1) {
        let Slot::View(part, _, false) = slot else {
            continue;
        };
        if part != group.source {
            continue;
        }
        let artifact = route
            .get(slot)
            .ok_or("An accepted same-part color view is missing.")?;
        references.push(reference(
            scope.root,
            &artifact.path(&scope.folder),
            mime(&artifact.extension).ok_or("Unsupported accepted color view format.")?,
            &artifact.sha256,
            Some(artifact.bytes),
            "accepted-color-reference",
            Some(slot.key()),
            &mut total,
        )?);
    }
    Ok(TexturePromptInputs {
        index: index as u8,
        group_id: group.id.clone(),
        part: group.source,
        manifest_sha: run.manifest.sha256.clone(),
        model_sha: group.model.sha256.clone(),
        references,
    })
}

fn texture_context(
    scope: &Scope,
    session: &str,
    req: &ViewPromptContextRequest,
    route: &Route,
) -> R<Value> {
    let group_id = req
        .group_id
        .as_deref()
        .ok_or("Choose an exact current texture group ID.")?;
    let inputs = texture_inputs(
        scope,
        &req.id,
        route,
        &req.expected_source_sha256s,
        group_id,
    )?;
    let mut targets = Vec::new();
    for face in [Face::Front, Face::Back] {
        let slot = Slot::Texture(inputs.index, face);
        let (recipe, lineage) = inputs.recipe(session, &req.id, slot)?;
        let prompt = existing(route, slot, &recipe);
        let occupied = route.get(slot).is_some();
        targets.push(json!({
            "slotId":slot.key(),"groupId":inputs.group_id,"part":inputs.part.key(),"view":face.key(),
            "purpose":"texture-reference","state":if occupied {"occupied"} else if prompt.is_some() {"already-saved"} else {"ready"},
            "lineageHash":lineage,"references":inputs.references,"savedPrompt":prompt,"blocked":occupied,
        }));
    }
    if &scope.load()? != route {
        return Err("The production revision changed during texture prompt context read.".into());
    }
    Ok(json!({
        "projectId":session,"characterId":req.id,"workflowRevision":route.revision,"stage":"texture-references",
        "purpose":"texture-reference","groupId":inputs.group_id,"partitionManifestSha256":inputs.manifest_sha,
        "groupGeometrySha256":inputs.model_sha,"targets":targets,"generationDispatched":false,
    }))
}

pub(crate) fn manual_view_prompt_context(
    root: &Path,
    session: &str,
    req: ViewPromptContextRequest,
) -> R<Value> {
    let scope = Scope::new(
        root,
        session,
        &req.project_id,
        &req.id,
        req.expected_revision,
        &req.expected_source_sha256s,
    )?;
    let route = scope.load()?;
    if req.purpose == PromptPurpose::TextureReference {
        return texture_context(&scope, session, &req, &route);
    }
    if req.group_id.is_some() {
        return Err("A group ID applies only to texture reference prompts.".into());
    }
    active_views(&route)?;
    if req.purpose == PromptPurpose::Depth {
        return depth_context(&scope, session, &req, &route);
    }
    let inputs = load_inputs(&scope, &req.id, &route, &req.expected_source_sha256s)?;
    let mut targets = Vec::new();
    for slot in route.stage_slots(1) {
        let Slot::View(part, face, false) = slot else {
            continue;
        };
        let (recipe, lineage) = recipe(session, &req.id, slot, &inputs)?;
        let prompt = existing(&route, slot, &recipe);
        let occupied = route.get(slot).is_some();
        let state = match (occupied, prompt.is_some()) {
            (true, _) => "occupied",
            (false, true) => "already-saved",
            (false, false) => "ready",
        };
        let mut refs: Vec<_> = inputs.originals.iter().collect();
        refs.extend(inputs.anchor_for(part, &slot.key()));
        let mut target = json!({"slotId":slot.key(),"part":part.key(),"view":face.key(),
            "purpose":"color","state":state,"lineageHash":lineage,"references":refs,
            "savedPrompt":prompt,"blocked":occupied});
        if let Some(mode) = inputs.hair_for(slot) {
            target["headHairMode"] = json!(mode);
            target["headHairGuidance"] = json!(mode.guidance());
        }
        targets.push(target);
    }
    if scope.load()? != route {
        return Err("The production revision changed during prompt context read.".into());
    }
    inputs.check_plan(scope.root)?;
    let mut result = json!({"projectId":session,"characterId":req.id,"workflowRevision":route.revision,
        "stage":"views","targets":targets,"generationDispatched":false});
    if let Some(plan) = &inputs.plan {
        // Inert user-authored data, once per response. No local file path and
        // no action, prompt overwrite, or provider request.
        result["referencePlan"] = plan.quoted();
    }
    Ok(result)
}

fn depth_context(
    scope: &Scope,
    session: &str,
    req: &ViewPromptContextRequest,
    route: &Route,
) -> R<Value> {
    let style = depth_style(DEPTH_STYLE)?;
    let mut targets = Vec::new();
    for slot in route.stage_slots(1) {
        let Slot::View(part, face, true) = slot else {
            continue;
        };
        let occupied = route.get(slot).is_some();
        let mut row = json!({
            "slotId":slot.key(),"part":part.key(),"view":face.key(),"purpose":"depth",
            "savedPrompt":null,"lineageHash":null,"references":[],"blocked":true,
        });
        row["state"] = match depth_pair(scope, route, slot) {
            Ok(Some(paired)) => {
                let (recipe, lineage) = depth_recipe(
                    session,
                    &req.id,
                    slot,
                    &req.expected_source_sha256s,
                    &paired,
                    &style,
                )?;
                let text = existing(route, slot, &recipe);
                row["lineageHash"] = json!(lineage);
                row["references"] = json!([paired, style]);
                row["savedPrompt"] = json!(text);
                row["blocked"] = json!(occupied);
                json!(if occupied {
                    "occupied"
                } else if text.is_some() {
                    "already-saved"
                } else {
                    "ready"
                })
            }
            Ok(None) => json!("missing-paired-color"),
            Err(_) => json!("unverified-paired-color"),
        };
        targets.push(row);
    }
    if &scope.load()? != route {
        return Err("The production revision changed during prompt context read.".into());
    }
    Ok(json!({
        "projectId":session,"characterId":req.id,"workflowRevision":route.revision,
        "stage":"views","purpose":"depth","bundledStyleId":DEPTH_STYLE_ID,
        "targets":targets,"generationDispatched":false,
    }))
}

pub(crate) fn save_manual_view_prompts(
    root: &Path,
    session: &str,
    req: SaveViewPromptsRequest,
) -> R<Value> {
    if req.outputs.is_empty() || req.outputs.len() > MAX_PROMPT_BATCH {
        return Err("Supply one to eight manual image prompt outputs.".into());
    }
    let scope = Scope::new(
        root,
        session,
        &req.project_id,
        &req.id,
        req.expected_revision,
        &req.expected_source_sha256s,
    )?;
    let mut route = scope.load()?;
    if req.group_id.is_none() {
        active_views(&route)?;
    }
    let _locks = scope.lock_for_commit(&route)?;
    let texture = req
        .group_id
        .as_deref()
        .map(|group| texture_inputs(&scope, &req.id, &route, &req.expected_source_sha256s, group))
        .transpose()?;
    let color_wanted = texture.is_none() && req.outputs.iter()
        .any(|out| matches!(view_slot(&out.slot_id), Some(Slot::View(.., false))));
    let depth_wanted = texture.is_none() && req.outputs.iter()
        .any(|out| matches!(view_slot(&out.slot_id), Some(Slot::View(.., true))));
    // The original mixed request establishes Color context before writing
    // any output. An invalid mandatory plan is a Color preflight failure,
    // not authority to publish just part of that mixed batch.
    let inputs = color_wanted
        .then(|| load_inputs(&scope, &req.id, &route, &req.expected_source_sha256s))
        .transpose()?;
    let style = depth_wanted.then(|| depth_style(DEPTH_STYLE)).transpose()?;
    let approved_color_basis = inputs.as_ref().filter(|i| i.plan.is_some()).map(|_| route.clone());
    let mut saved_color = false;
    let mut seen = BTreeSet::new();
    let mut results = Vec::new();
    let mut saved_count = 0;
    for output in req.outputs {
        let id = output.slot_id;
        let Some(slot) = prompt_slot(&id).filter(|slot| match (texture.as_ref(), slot) {
            (Some(t), Slot::Texture(i, Face::Front | Face::Back)) => *i == t.index,
            (None, Slot::View(..)) => true,
            _ => false,
        }) else {
            // Do not echo arbitrary text or paths as a slot identifier.
            results.push(json!({"slotId":null,"status":"stale-or-owner-mismatch"}));
            continue;
        };
        let key = slot.key();
        if !seen.insert(key.clone()) {
            results.push(json!({"slotId":key,"status":"duplicate"}));
            continue;
        }
        let (recipe, expected) = match slot {
            Slot::View(_, _, true) => {
                let paired = match depth_pair(&scope, &route, slot) {
                    Ok(Some(paired)) => paired,
                    failure => {
                        let status = if matches!(failure, Ok(None)) {
                            "missing-paired-color"
                        } else {
                            "unverified-paired-color"
                        };
                        results.push(json!({"slotId":key,"status":status}));
                        continue;
                    }
                };
                depth_recipe(
                    session,
                    &req.id,
                    slot,
                    &req.expected_source_sha256s,
                    &paired,
                    style.as_ref().ok_or("Missing verified depth style.")?,
                )?
            }
            Slot::Texture(..) => texture
                .as_ref()
                .ok_or("Missing texture context.")?
                .recipe(session, &req.id, slot)?,
            _ => recipe(
                session,
                &req.id,
                slot,
                inputs.as_ref().ok_or("Missing color context.")?,
            )?,
        };
        let status = if output.lineage_hash != expected {
            "stale-lineage"
        } else if existing(&route, slot, &recipe).is_some() {
            "already-saved"
        } else if route.get(slot).is_some() {
            "occupied"
        } else if let Ok(prompt) = validate_prompt(&output.prompt) {
            let records = route.manual_view_prompts.entry(key.clone()).or_default();
            if records.len() >= MAX_PROMPT_HISTORY {
                "history-full"
            } else {
                records.push(SavedViewPrompt {
                    recipe_sha256: recipe,
                    prompt: prompt.into(),
                    previous: Vec::new(),
                });
                saved_count += 1;
                saved_color |= matches!(slot, Slot::View(.., false));
                "saved"
            }
        } else {
            "invalid"
        };
        results.push(json!({"slotId":key,"status":status}));
    }
    if saved_count > 0 {
        if saved_color && let Some(basis) = &approved_color_basis {
            if &scope.load()? != basis {
                return Err("The production revision changed before saving the Color prompts.".into());
            }
            inputs.as_ref().ok_or("Missing Color prompt context.")?.check_plan(scope.root)?;
        }
        if let Some(texture) = &texture {
            // Cooperating writers hold the route lease. Recheck physical inputs too.
            let current = texture_inputs(
                &scope,
                &req.id,
                &route,
                &req.expected_source_sha256s,
                &texture.group_id,
            )?;
            if current.model_sha != texture.model_sha
                || current.manifest_sha != texture.manifest_sha
                || current.references != texture.references
            {
                return Err("Texture inputs changed before saving the prompt.".into());
            }
        }
        route
            .save(&scope.folder)
            .map_err(|_| "Could not commit the manual prompts to the production route.")?;
    }
    Ok(json!({"projectId":session,"characterId":req.id,
        "expectedRevision":req.expected_revision,"workflowRevision":route.revision,
        "remaining":results.iter().filter(|x| !matches!(x["status"].as_str(),Some("saved"|"already-saved"))).count(),
        "results":results,"saved":saved_count,"stageAdvanced":false,"generationDispatched":false}))
}

#[cfg(test)]
pub(crate) use tests::{empty_texture_batch_fixture, empty_texture_prompt_fixture, texture_handoff_fixture, textured_triangle};

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (
        tempfile::TempDir,
        ViewPromptScope,
        PathBuf,
        PathBuf,
        Vec<u8>,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = "project-ViewCopyTest";
        let card = "character-AABBCC";
        let dir = root.join("characters").join(card);
        let source_folder = dir.join("references");
        fs::create_dir_all(&source_folder).unwrap();
        let former = source_folder.join("test.png");
        image::RgbImage::from_pixel(32, 32, image::Rgb([17, 34, 51]))
            .save(&former)
            .unwrap();
        let bytes = fs::read(&former).unwrap();
        let hash = digest(&bytes);
        let reference = source_folder.join(format!("{hash}.png"));
        fs::rename(&former, &reference).unwrap();
        let write = |path: &Path, data: Value| fs::write(path, data.to_string()).unwrap();
        write(
            &root.join("aetherflow-project.json"),
            json!({"format":1,"id":project,"name":"View copy"}),
        );
        write(
            &root.join("characters.json"),
            json!({"format":1,"catalog":{"active":card,"entries":[{
                "id":card,"name":"Character","stage":"references","exported":null,
                "references":[{"name":"test.png","id":hash,"extension":"png"}]
            }]}}),
        );
        let file = dir.join(INDEX);
        write(
            &file,
            json!({"format":1,"revision":7,"completed":1,"items":{},"floors":{},"source":[hash]}),
        );
        let context = ViewPromptScope {
            root: root.clone(),
            project: project.into(),
            card: card.into(),
            revision: 7,
            source: vec![hash],
            texture_group: None,
        };
        (temp, context, dir, reference, bytes)
    }

    pub(crate) fn textured_triangle(color: [u8; 3]) -> Vec<u8> {
        textured_triangles(color, 1)
    }

    fn textured_triangles(color: [u8; 3], count: usize) -> Vec<u8> {
        let base = super::super::tests::triangles(1);
        let len = u32::from_le_bytes(base[12..16].try_into().unwrap()) as usize;
        let mut data: Value = serde_json::from_slice(&base[20..20 + len]).unwrap();
        let mut buffer = base[28 + len..].to_vec();
        buffer.extend(
            [0f32, 0., 1., 0., 0., 1.]
                .into_iter()
                .flat_map(f32::to_le_bytes),
        );
        let mut png = io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(8, 8, image::Rgb(color))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        data["bufferViews"].as_array_mut().unwrap().extend([
            json!({"buffer":0,"byteOffset":36,"byteLength":24}),
            json!({"buffer":0,"byteOffset":60,"byteLength":png.len()}),
        ]);
        buffer.extend(png);
        data["buffers"][0]["byteLength"] = json!(buffer.len());
        data["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({"bufferView":1,"componentType":5126,"count":3,"type":"VEC2"}));
        data["images"] = json!([{"bufferView":2,"mimeType":"image/png"}]);
        data["textures"] = json!([{"source":0}]);
        data["materials"] = json!([{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}]);
        data["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(1);
        data["meshes"][0]["primitives"][0]["material"] = json!(0);
        data["meshes"][0]["primitives"] =
            json!(vec![data["meshes"][0]["primitives"][0].clone(); count]);
        let mut desc = serde_json::to_vec(&data).unwrap();
        desc.resize(desc.len().next_multiple_of(4), b' ');
        buffer.resize(buffer.len().next_multiple_of(4), 0);
        let mut out = b"glTF".to_vec();
        for field in [
            2,
            (28 + desc.len() + buffer.len()) as u32,
            desc.len() as u32,
        ] {
            out.extend(field.to_le_bytes());
        }
        out.extend(b"JSON");
        out.extend(desc);
        out.extend((buffer.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(buffer);
        out
    }

    fn fixture_blob(dir: &Path, name: &str, bytes: &[u8], triangles: Option<usize>) -> Artifact {
        let a = Artifact {
            sha256: digest(bytes),
            bytes: bytes.len() as u64,
            extension: name.rsplit_once('.').unwrap().1.into(),
            original: name.into(),
            triangles,
        };
        store_bytes(dir, &a, bytes).unwrap();
        a
    }

    fn fixture_image(dir: &Path, name: &str, red: u8) -> Artifact {
        let mut bytes = io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(32, 24, image::Rgb([red, 51, 62]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        fixture_blob(dir, name, &bytes.into_inner(), None)
    }

    fn texture_group_fixture() -> (tempfile::TempDir, ViewPromptScope, PathBuf, Route) {
        let (temp, mut view, dir, _, _) = fixture();
        let mut route = Route::open(&dir).unwrap();
        let stored =
            |name: &str, bytes: &[u8], triangles| fixture_blob(&dir, name, bytes, triangles);
        let image = |name: &str, red| fixture_image(&dir, name, red);
        for (part, red) in [(Part::Head, 71), (Part::Body, 102)] {
            for (prefix, segment) in [("mesh", false), ("segmented", true)] {
                let name = format!("{prefix}-{}.glb", part.key());
                let n = 1 + usize::from(segment) + 2 * usize::from(part == Part::Body);
                route.items.insert(
                    Slot::Mesh(part, segment).key(),
                    vec![stored(&name, &super::super::tests::triangles(n), Some(n))],
                );
            }
            for (i, face) in [Face::Front, Face::Back, Face::Left, Face::Right]
                .into_iter()
                .enumerate()
            {
                let color = Slot::View(part, face, false).key();
                route.items.insert(
                    color.clone(),
                    vec![image(&format!("{color}.png"), red + i as u8)],
                );
                let depth = Slot::View(part, face, true).key();
                route.items.insert(
                    depth.clone(),
                    vec![image(&format!("{depth}.png"), 16 + i as u8)],
                );
            }
        }
        let groups: Vec<_> = ["head", "upper_body", "lower_body"].into_iter().enumerate().map(|(index, name)| {
            json!({"id":name, "name":name, "source":if index == 0 {"head"} else {"body"}, "components":1,
                "swatch":[63, 19, 190], "model":stored(&format!("{name}.fbx"), name.as_bytes(), None),
                "front":image(&format!("{name}-front.png"), 10+2*index as u8),
                "back":image(&format!("{name}-back.png"), 11+2*index as u8)})
        }).collect();
        let baseline = stored("partition.blend", b"synthetic partition", None);
        let sources = [Part::Head, Part::Body]
            .map(|p| route.get(Slot::Mesh(p, true)).unwrap().sha256.clone());
        let component = |i: usize| format!("{:024x}", i + 1);
        let components = groups.iter().enumerate().map(|(i,g)| {
            json!({"componentId":component(i),"source":g["source"],"sourceHash":sources[usize::from(i > 0)],
                "object":g["name"],"vertexCount":3,"faceCount":1,
                "bounds":{"min":[0,0,0],"max":[1,1,1]},"materials":[]})
        }).collect::<Vec<_>>();
        let receipt = |mut value: Value| {
            value["format"] = 1.into();
            value["sourceHashes"] = json!({"head":sources[0],"body":sources[1]});
            value["autoexec"] = "disabled".into();
            value["blenderVersion"] = "5.3.0".into();
            serde_json::to_vec(&value).unwrap()
        };
        let inventory = stored(
            "inventory.json",
            &receipt(json!({
                "modelHash":baseline.sha256,"inventory":components,
            })),
            None,
        );
        let members = groups.iter().enumerate().map(|(i,g)| {
            json!({"id":g["id"],"name":g["name"],"source":g["source"],"componentIds":[component(i)],
                "modelHash":g["model"]["sha256"],"frontHash":g["front"]["sha256"],"backHash":g["back"]["sha256"],
                "surfaceSignature":"c".repeat(64),"preservation":{"worldSurfacePreserved":true}})
        }).collect::<Vec<_>>();
        let overview = vec![groups[0]["front"].clone(); 4];
        let manifest = stored(
            "groups.json",
            &receipt(json!({
                "inventoryHash":inventory.sha256,"baselineHash":baseline.sha256,
                "overviewHashes":overview.iter().map(|a| &a["sha256"]).collect::<Vec<_>>(),"groups":members,
            })),
            None,
        );
        let group_state = json!({
            "inventory":[{"sources":sources,"count":components.len(),"model":baseline,"report":inventory}],
            "runs":[{"inventory":0,"manifest":manifest,"baseline":baseline,"groups":groups,"overview":overview}],
            "inventory_current":0,"run_current":0
        });
        route.groups = serde_json::from_value(group_state).unwrap();
        route.completed = 8;
        let front = Slot::Texture(0, Face::Front);
        let back = Slot::Texture(0, Face::Back);
        let body = Slot::Texture(1, Face::Front);
        let older = image("older-head-front.png", 30);
        let latest = image("latest-head-front.png", 31);
        route
            .items
            .insert(front.key(), vec![older.clone(), latest.clone()]);
        route.items.insert(
            back.key(),
            vec![image("older-back.png", 36), image("latest-back.png", 37)],
        );
        route.items.insert(
            body.key(),
            vec![image("older-body.png", 41), image("latest-body.png", 42)],
        );
        for (i, slot) in route.stage_slots(8).into_iter().enumerate() {
            route
                .items
                .entry(slot.key())
                .or_insert_with(|| vec![image(&format!("texture-{i}.png"), 210 + i as u8)]);
        }
        route.save(&dir).unwrap();
        view.revision = route.revision;
        view.texture_group = Some("head".into());
        (temp, view, dir, route)
    }

    pub(crate) fn empty_texture_batch_fixture() -> (tempfile::TempDir, ViewPromptScope, Route) {
        let (temp, mut view, dir, mut route) = texture_group_fixture();
        for slot in [Slot::Texture(0, Face::Back), Slot::Texture(1, Face::Back)] {
            route.items.remove(&slot.key());
        }
        route.save(&dir).unwrap();
        view.revision = route.revision;
        (temp, view, route)
    }

    pub(crate) fn empty_texture_prompt_fixture() -> (tempfile::TempDir, ViewPromptScope, Route) {
        let (temp, mut view, dir, mut route) = texture_group_fixture();
        route.items.remove(&Slot::Texture(1, Face::Back).key());
        route.save(&dir).unwrap();
        view.revision = route.revision;
        view.texture_group = Some("upper_body".into());
        (temp, view, route)
    }

    /// Saved native metadata and byte fixtures, not the output of a Blender run.
    pub(crate) fn texture_handoff_fixture() -> (tempfile::TempDir, ViewPromptScope, Route) {
        let (temp, mut view, _, mut route) = texture_group_fixture();
        let partition = route.group_run().unwrap().manifest.sha256.clone();
        for face in [Face::Front, Face::Back] {
            let slot = Slot::Texture(0, face);
            let (i, a) = route.pending_texture(slot).unwrap();
            route = view
                .accept_texture_version(slot, i, &a.sha256, &partition)
                .unwrap();
            view.revision = route.revision;
        }
        (temp, view, route)
    }

    #[test]
    fn character_head_hair_preference_has_no_texture_reference_scope() {
        let (_temp, view, folder, baseline) = texture_group_fixture();
        let context = |route: &Route| manual_view_prompt_context(
            &view.root,
            &view.project,
            serde_json::from_value(json!({
                "projectId":view.project,"id":view.card,"expectedRevision":route.revision,
                "expectedSourceSha256s":view.source,
                "purpose":"texture-reference","groupId":view.texture_group,
            })).unwrap(),
        ).unwrap();
        let mut saved = baseline.clone();
        let before = context(&baseline);
        let authority = fs::read(folder.join(INDEX)).unwrap();
        assert!(view.save_head_hair_mode(&baseline, HeadHairMode::Simplified).is_err());
        assert_eq!(fs::read(folder.join(INDEX)).unwrap(), authority);
        // Test fixture for a setting retained from the earlier Views stage;
        // the Texture stage itself cannot write it.
        saved.head_hair_mode = Some(HeadHairMode::Simplified);
        saved.save(&folder).unwrap();
        let mut after = context(&saved);
        after["workflowRevision"] = json!(baseline.revision);
        assert_eq!(after, before);
    }

    #[test]
    fn texture_history_pins_face_group_partition_and_ancestry_floor() {
        let (_temp, mut view, dir, route) = texture_group_fixture();
        let run = route.group_run().unwrap();
        let manifest = run.manifest.clone();
        let baseline = run.baseline.clone();
        let mut group_state = serde_json::to_value(&route.groups).unwrap();
        let stored =
            |name: &str, bytes: &[u8], triangles| fixture_blob(&dir, name, bytes, triangles);
        let image = |name: &str, red| fixture_image(&dir, name, red);
        let front = Slot::Texture(0, Face::Front);
        let back = Slot::Texture(0, Face::Back);
        let body = Slot::Texture(1, Face::Front);
        let older = route.items[&front.key()][0].clone();
        let latest = route.items[&front.key()][1].clone();
        let front_pin = view.texture_history_lineage(front).unwrap();
        assert_ne!(front_pin, view.texture_history_lineage(back).unwrap());
        assert!(view.texture_history_lineage(body).is_err());
        assert!(
            view.preview_view_version(front, 0, &older.sha256, None)
                .is_err()
        );
        assert!(
            view.restore_view_version(
                back,
                0,
                &route.items[&back.key()][0].sha256,
                Some(&front_pin)
            )
            .is_err()
        );
        let before = fs::read(dir.join(INDEX)).unwrap();
        let original_current = fs::read(latest.path(&dir)).unwrap();
        for (slot, i, hash, partition) in [
            (front, 1, &latest.sha256, &older.sha256),
            (front, 0, &older.sha256, &manifest.sha256),
            (back, 1, &latest.sha256, &manifest.sha256),
            (
                body,
                1,
                &route.items[&body.key()][1].sha256,
                &manifest.sha256,
            ),
        ] {
            assert!(
                view.reject_texture_version(slot, i, hash, partition)
                    .is_err()
            );
        }
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
        assert_eq!(
            view.preview_view_version(front, 0, &older.sha256, Some(&front_pin))
                .unwrap()
                .0
                .get_pixel(0, 0)
                .0,
            [30, 51, 62, 255]
        );
        let guide = run.groups[0].front.clone();
        for file in [&manifest, &guide, &older, &latest] {
            let path = file.path(&dir);
            let original = fs::read(&path).unwrap();
            let mut bad = original.clone();
            bad[0] ^= 1;
            fs::write(&path, bad).unwrap();
            if file != &latest {
                assert!(
                    view.preview_view_version(front, 0, &older.sha256, Some(&front_pin))
                        .is_err()
                );
                assert!(
                    view.restore_view_version(front, 0, &older.sha256, Some(&front_pin))
                        .is_err()
                );
            }
            if file != &older {
                assert!(
                    view.reject_texture_version(front, 1, &latest.sha256, &manifest.sha256)
                        .is_err()
                );
            }
            assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
            fs::write(path, original).unwrap();
        }
        let rejected = view
            .reject_texture_version(front, 1, &latest.sha256, &manifest.sha256)
            .unwrap();
        assert_eq!(
            (rejected.completed, rejected.revision),
            (8, route.revision + 1)
        );
        assert_eq!(rejected.items, route.items);
        assert_eq!(rejected.get(front), None);
        assert_eq!(rejected.rejected_texture(front), Some(&latest));
        assert_eq!(rejected.get(back), route.get(back));
        assert_eq!(rejected.get(body), route.get(body));
        assert_eq!(
            rejected
                .view_history(front)
                .map(|(i, _)| i)
                .collect::<Vec<_>>(),
            [1, 0]
        );
        assert_eq!(Route::open(&dir).unwrap(), rejected);
        assert_eq!(fs::read(latest.path(&dir)).unwrap(), original_current);
        let dest = tempfile::tempdir().unwrap();
        assert!(
            rejected
                .handoff(&dir, dest.path())
                .unwrap_err()
                .contains("head · front needs")
        );
        assert_eq!(dest.path().read_dir().unwrap().count(), 0);
        assert!(
            view.reject_texture_version(front, 1, &latest.sha256, &manifest.sha256)
                .is_err()
        );
        view.revision = rejected.revision;
        assert_eq!(
            view.preview_view_version(front, 1, &latest.sha256, Some(&front_pin))
                .unwrap()
                .0
                .get_pixel(0, 0)
                .0,
            [31, 51, 62, 255]
        );
        let updated = view
            .restore_view_version(front, 0, &older.sha256, Some(&front_pin))
            .unwrap();
        assert_eq!(updated.completed, 8);
        let mut expected = route.items.clone();
        expected.get_mut(&front.key()).unwrap().push(older.clone());
        assert_eq!(updated.items, expected);
        assert_eq!(updated.get(front), Some(&older));
        assert!(updated.texture_version_rejected(front, 1));
        assert!(!updated.texture_version_rejected(front, 2));
        assert_eq!(Route::open(&dir).unwrap(), updated);
        assert!(
            view.restore_view_version(front, 0, &older.sha256, Some(&front_pin))
                .is_err()
        );

        assert!(
            updated
                .handoff(&dir, dest.path())
                .unwrap_err()
                .contains("Accept head · front")
        );
        view.revision = updated.revision;
        let snap = fs::read(dir.join(INDEX)).unwrap();
        assert!(
            view.accept_texture_version(front, 0, &older.sha256, &manifest.sha256)
                .is_err()
        );
        assert!(
            view.accept_texture_version(front, 2, &older.sha256, &latest.sha256)
                .is_err()
        );
        let path = older.path(&dir);
        let original = fs::read(&path).unwrap();
        let mut bad = original.clone();
        bad[0] ^= 1;
        fs::write(&path, &bad).unwrap();
        assert!(
            view.accept_texture_version(front, 2, &older.sha256, &manifest.sha256)
                .is_err()
        );
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), snap);
        fs::write(&path, &original).unwrap();
        let mut reviewed = view
            .accept_texture_version(front, 2, &older.sha256, &manifest.sha256)
            .unwrap();
        assert_eq!(reviewed.items, updated.items);
        assert!(reviewed.texture_accepted(front));
        assert!(!reviewed.texture_accepted(back));
        assert!(!reviewed.texture_accepted(body));
        assert!(
            reviewed
                .handoff(&dir, dest.path())
                .unwrap_err()
                .contains("Accept head · back")
        );
        assert_eq!(dest.path().read_dir().unwrap().count(), 0);
        view.revision = reviewed.revision;
        assert!(
            view.reject_texture_version(front, 2, &older.sha256, &manifest.sha256)
                .is_err()
        );
        let body_hash = reviewed.get(body).unwrap().sha256.clone();
        assert!(
            view.accept_texture_version(body, 1, &body_hash, &manifest.sha256)
                .is_err()
        );
        let delivery_parent = dir.join("texture-handoffs");
        assert!(
            view.prepare_texture_group_package(0, &manifest.sha256, None)
                .is_err()
        );
        assert!(!delivery_parent.exists());
        let back_hash = reviewed.get(back).unwrap().sha256.clone();
        reviewed = view
            .accept_texture_version(back, 1, &back_hash, &manifest.sha256)
            .unwrap();
        let restarted = Route::open(&dir).unwrap();
        assert_eq!(restarted, reviewed);
        view.revision = restarted.revision;
        let before_package = fs::read(dir.join(INDEX)).unwrap();
        assert!(
            view.prepare_texture_group_package(1, &manifest.sha256, None)
                .is_err()
        );
        assert!(
            view.prepare_texture_group_package(0, &latest.sha256, None)
                .is_err()
        );
        assert!(!delivery_parent.exists());
        let (one, guard) = view
            .prepare_texture_group_package(0, &manifest.sha256, None)
            .unwrap();
        drop(guard);
        assert_eq!(
            one.files
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            [
                "head.fbx",
                "front-paint-reference.png",
                "back-paint-reference.png"
            ]
        );
        let contents = [
            &restarted.group_run().unwrap().groups[0].model,
            restarted.get(front).unwrap(),
            restarted.get(back).unwrap(),
        ];
        for ((_, file), a) in one.files.iter().zip(contents) {
            assert!(a.matches(&fs::read(file).unwrap()));
        }
        assert!(
            !delivery_parent.read_dir().unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.'))
        );
        assert!(!restarted.texture_accepted(body));
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before_package);
        let status = view.texture_package_status().unwrap();
        assert_eq!(status[0].as_ref().unwrap(), &one);
        assert!(status[1..].iter().all(Result::is_err));
        assert!(view.continue_after_texture_packages().is_err());
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before_package);
        assert_eq!(
            view.prepare_texture_group_package(0, &manifest.sha256, Some(&one.lineage))
                .unwrap()
                .0,
            one
        );
        let copied = &one.files[1].1;
        fs::write(copied, &bad).unwrap();
        assert!(
            view.prepare_texture_group_package(0, &manifest.sha256, None)
                .is_err()
        );
        assert_eq!(fs::read(copied).unwrap(), bad);
        fs::write(copied, &original).unwrap();
        fs::write(&path, &bad).unwrap();
        assert!(
            view.prepare_texture_group_package(0, &manifest.sha256, Some(&one.lineage))
                .is_err()
        );
        assert_eq!(fs::read(copied).unwrap(), original);
        fs::write(&path, &original).unwrap();
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before_package);
        let back_pin = view.texture_history_lineage(back).unwrap();
        let previous = restarted.items[&back.key()][0].sha256.clone();
        let restored_back = view
            .restore_view_version(back, 0, &previous, Some(&back_pin))
            .unwrap();
        assert!(restored_back.texture_accepted(front));
        assert!(!restored_back.texture_accepted(back));
        assert!(
            view.prepare_texture_group_package(0, &manifest.sha256, None)
                .is_err()
        );
        view.revision = restored_back.revision;
        assert!(
            view.prepare_texture_group_package(0, &manifest.sha256, None)
                .is_err()
        );

        let mut ready = restored_back;
        for slot in ready.stage_slots(8) {
            if ready.texture_accepted(slot) {
                continue;
            }
            let Slot::Texture(group, _) = slot else {
                unreachable!()
            };
            view.texture_group = Some(ready.group_run().unwrap().groups[group as usize].id.clone());
            view.revision = ready.revision;
            let (i, a) = ready.pending_texture(slot).unwrap();
            ready = view
                .accept_texture_version(slot, i, &a.sha256, &manifest.sha256)
                .unwrap();
        }
        assert_eq!(ready.completed, 8);
        view.texture_group = Some("head".into());
        view.revision = ready.revision;
        assert!(
            view.prepare_texture_group_package(0, &manifest.sha256, Some(&one.lineage))
                .is_err()
        );
        let (replacement_package, guard) = view
            .prepare_texture_group_package(0, &manifest.sha256, None)
            .unwrap();
        drop(guard);
        assert_ne!(replacement_package.directory, one.directory);
        let probe = view
            .inspect_texture_package(&ready, 0, "head", &manifest.sha256)
            .unwrap();
        assert_eq!(probe.status, "verified");
        assert_eq!(probe.lineage, replacement_package.lineage);

        assert_eq!(
            digest(&fs::read(&replacement_package.files[2].1).unwrap()),
            previous
        );
        assert_eq!(digest(&fs::read(&one.files[2].1).unwrap()), back_hash);
        // Reopening the same project and restoring a portable copy are different
        // boundaries: the copy keeps approvals and inputs, not derived folders.
        let original_packages = ready
            .group_run()
            .unwrap()
            .groups
            .iter()
            .enumerate()
            .map(|(i, group)| {
                let mut group_view = view.clone();
                group_view.texture_group = Some(group.id.clone());
                group_view
                    .prepare_texture_group_package(i as u8, &manifest.sha256, None)
                    .unwrap()
                    .0
            })
            .collect::<Vec<_>>();
        let library_folder = tempfile::tempdir().unwrap();
        let library = projects::Library::at(library_folder.path().to_path_buf());
        let project = projects::Project::open(&view.root).unwrap();
        let snapshot = library.backup(&project, None).unwrap();
        let restored = library.restore(&snapshot).unwrap();
        let (root, info) = projects::inspect_project(&restored.root).unwrap();
        assert_ne!(info.id, view.project);
        let restored_dir = root.join("characters").join(&view.card);
        let restored_index = fs::read(restored_dir.join(INDEX)).unwrap();
        assert_eq!(restored_index, fs::read(dir.join(INDEX)).unwrap());
        assert_eq!(Route::open(&restored_dir).unwrap(), ready);
        let mut restored_view = view.clone();
        restored_view.root = root;
        restored_view.project = info.id;
        assert!(
            restored_view
                .texture_package_status()
                .unwrap()
                .iter()
                .all(Result::is_err)
        );
        assert!(
            restored_view
                .continue_after_texture_packages()
                .unwrap_err()
                .contains("missing")
        );
        assert!(!restored_dir.join("texture-handoffs").exists());
        assert_eq!(fs::read(restored_dir.join(INDEX)).unwrap(), restored_index);
        for (i, (group, original_package)) in ready
            .group_run()
            .unwrap()
            .groups
            .iter()
            .zip(&original_packages)
            .enumerate()
        {
            restored_view.texture_group = Some(group.id.clone());
            for face in [Face::Front, Face::Back] {
                assert!(ready.texture_accepted(Slot::Texture(i as u8, face)));
            }
            let (prepared, guard) = restored_view
                .prepare_texture_group_package(i as u8, &manifest.sha256, None)
                .unwrap();
            drop(guard);
            assert_ne!(prepared.lineage, original_package.lineage);
            assert!(prepared.directory.starts_with(&restored_dir));
            for ((name, path), (original_name, original_path)) in
                prepared.files.iter().zip(&original_package.files)
            {
                assert_eq!(name, original_name);
                assert_eq!(fs::read(path).unwrap(), fs::read(original_path).unwrap());
            }
        }
        assert_eq!(fs::read(restored_dir.join(INDEX)).unwrap(), restored_index);
        let verified = restored_view
            .texture_package_status()
            .unwrap()
            .into_iter()
            .collect::<R<Vec<_>>>()
            .unwrap();
        let altered = &verified[1].files[0].1;
        let original_model = fs::read(altered).unwrap();
        fs::write(altered, vec![0; original_model.len()]).unwrap();
        let status = restored_view.texture_package_status().unwrap();
        assert!(status[0].is_ok() && status[1].is_err() && status[2].is_ok());
        assert!(
            restored_view
                .continue_after_texture_packages()
                .unwrap_err()
                .contains("upper_body")
        );
        assert_eq!(fs::read(restored_dir.join(INDEX)).unwrap(), restored_index);
        fs::write(altered, &original_model).unwrap();
        let completed = restored_view.continue_after_texture_packages().unwrap();
        let mut expected = ready.clone();
        expected.completed = 9;
        expected.revision += 1;
        assert_eq!(completed, expected);
        assert_eq!(Route::open(&restored_dir).unwrap(), expected);
        assert!(restored_view.continue_after_texture_packages().is_err());
        for (package, original) in verified.iter().zip(&original_packages) {
            for ((_, path), (_, original_path)) in package.files.iter().zip(&original.files) {
                assert_eq!(fs::read(path).unwrap(), fs::read(original_path).unwrap());
            }
        }
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), restored_index);
        assert_eq!(Route::open(&dir).unwrap(), ready);
        fs::write(&path, &bad).unwrap();
        assert!(ready.handoff(&dir, dest.path()).is_err());
        assert_eq!(dest.path().read_dir().unwrap().count(), 0);
        assert_eq!(Route::open(&dir).unwrap(), ready);
        fs::write(&path, &original).unwrap();
        let (complete, packaged) = ready.handoff(&dir, dest.path()).unwrap();
        assert_eq!(complete.completed, 9);
        assert_eq!(
            fs::read(packaged.join("head/reference-front.png")).unwrap(),
            original
        );
        let package: Value =
            serde_json::from_slice(&fs::read(packaged.join("handoff.json")).unwrap()).unwrap();
        for (i, g) in package["groups"].as_array().unwrap().iter().enumerate() {
            for (face, name) in [
                (Face::Front, "reference-front"),
                (Face::Back, "reference-back"),
            ] {
                let record = g["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|x| x["role"] == name)
                    .unwrap();
                assert_eq!(
                    record["sha256"],
                    ready.get(Slot::Texture(i as u8, face)).unwrap().sha256
                );
            }
        }
        let head_return = Slot::Return(0);
        let body_return = Slot::Return(1);
        let mut imported = complete.clone();
        let accept = |pin: &ReturnReview| {
            accept_texture_return(&view.root, &view.project, &view.card, &view.source, pin)
        };
        let preview = |pin: &ReturnReview| {
            preview_texture_return(&view.root, &view.project, &view.card, &view.source, pin)
        };
        for index in 0..3 {
            let model = dest.path().join(format!("return-{index}.glb"));
            fs::write(&model, textured_triangle([32, 19 + index * 30, 82])).unwrap();
            imported = imported.ingest(&dir, Slot::Return(index), &model).unwrap();
        }
        assert!(
            imported
                .assemble(&dir)
                .unwrap_err()
                .contains("Review and accept")
        );
        let pin = imported.return_review(head_return).unwrap();
        let unchanged = fs::read(dir.join(INDEX)).unwrap();
        assert_eq!(preview(&pin).unwrap().triangles, 1);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), unchanged);
        let reviewed = accept(&pin).unwrap();
        assert_eq!(reviewed.completed, 9);
        assert_eq!(Route::open(&dir).unwrap(), reviewed);
        assert!(reviewed.return_accepted(head_return));
        assert!(!reviewed.return_accepted(body_return));
        assert!(accept(&pin).is_err()); // old revision, even though bytes remain
        let body = reviewed.return_review(body_return).unwrap();
        let file = reviewed.get(body_return).unwrap().path(&dir);
        let good = fs::read(&file).unwrap();
        fs::write(&file, vec![0; good.len()]).unwrap();
        assert!(preview(&body).is_err());
        assert!(accept(&body).is_err());
        assert_eq!(Route::open(&dir).unwrap(), reviewed);
        fs::write(&file, good).unwrap();
        let reviewed = accept(&body).unwrap();
        let replacement = dest.path().join("replacement.glb");
        fs::write(&replacement, textured_triangle([90, 120, 82])).unwrap();
        let updated = reviewed.ingest(&dir, head_return, &replacement).unwrap();
        assert!(!updated.return_accepted(head_return));
        assert!(updated.return_accepted(body_return));
        assert_eq!(updated.items[&head_return.key()].len(), 2);
        assert!(
            updated
                .assemble(&dir)
                .unwrap_err()
                .contains("Review and accept")
        );
        assert_eq!(Route::open(&dir).unwrap(), updated);
        let accepted = accept(&updated.return_review(head_return).unwrap()).unwrap();
        let accepted = accept(&accepted.return_review(Slot::Return(2)).unwrap()).unwrap();
        let reopened_returns = Route::open(&dir).unwrap();
        assert_eq!(reopened_returns, accepted);
        assert!((0..3).all(|i| accepted.return_accepted(Slot::Return(i))));
        let model = accepted.get(head_return).unwrap();
        let bytes = fs::read(model.path(&dir)).unwrap();
        fs::write(model.path(&dir), vec![0; bytes.len()]).unwrap();
        let err = accepted.assemble(&dir).unwrap_err();
        assert!(
            err.to_lowercase().contains("checksum")
                || err.contains("hash")
                || err.contains("digest"),
            "{err}"
        );
        assert_eq!(Route::open(&dir).unwrap(), accepted);
        fs::write(model.path(&dir), bytes).unwrap();

        // Fixture assembly with a real textured GLB, and a portable proof
        // matching the production report schema. No modeling process is run.
        {
            let snapshot = fs::read(dir.join(INDEX)).unwrap();
            let run = accepted.group_run().unwrap();
            let output = stored("assembled.blend", b"unfitted assembly fixture", None);
            let preview_file = stored(
                "assembly.glb",
                &textured_triangles([75, 120, 33], 3),
                Some(3),
            );
            let inputs = (0..3)
                .map(|i| accepted.get(Slot::Return(i)).unwrap().sha256.clone())
                .collect::<Vec<_>>();
            let map: BTreeMap<_, _> = run
                .groups
                .iter()
                .map(|g| {
                    (
                        &g.id,
                        json!({
                            "matchedFaceCount":1,"baselineFaceCount":1,"referenceFaceCount":1,
                            "restoredActiveUVName":"UVMap","maxPositionError":0,
                        }),
                    )
                })
                .collect();
            let mut proof = json!({
                "schemaVersion":1,"ok":true,"mode":"assemble-returns","autoexec":"disabled",
                "blenderVersion":"5.3.0","outputHash":output.sha256,"previewHash":preview_file.sha256,
                "partitionHash":manifest.sha256,"baselineHash":run.baseline.sha256,
                "inputHashes":inputs,"sourceHashes":run.groups.iter().map(|g| &g.id).zip(&inputs).collect::<BTreeMap<_,_>>(),
                "geometryCorrespondenceProven":true,"rigWeightsActionsPreserved":true,
                "rigCoreBeforeHash":manifest.sha256,"rigCoreAfterHash":manifest.sha256,
                "globalAlignment":{"applied":false,"rotationGuessed":false},
                "groupCorrespondence":map,"mappedFaceCount":3,"maxPositionError":0,"tolerance":0.000025,
            });
            let proof_file = stored(
                "surface-mapping-report.json",
                &serde_json::to_vec(&proof).unwrap(),
                None,
            );
            let mut json = serde_json::to_value(&accepted).unwrap();
            json["assembly"] = json!({"assemblies":[{
                "model":output,"proof":proof_file,"preview":preview_file,"partition":manifest.sha256,
                "inputs":inputs,"mapped_faces":3,
            }],"fits":[],"assembly":0,"fit":null});
            fs::write(dir.join(INDEX), serde_json::to_vec(&json).unwrap()).unwrap();
            let live = Route::open(&dir).unwrap();
            let pin = live
                .assembly_review(&view.root, &view.project, &view.card)
                .unwrap();
            let preview = |p| {
                preview_textured_assembly(&view.root, &view.project, &view.card, &view.source, p)
            };
            let accept = |p| {
                accept_textured_assembly(&view.root, &view.project, &view.card, &view.source, p)
            };
            let before = fs::read(dir.join(INDEX)).unwrap();
            assert!(
                live.fit_head(&dir, FitTransform::default())
                    .unwrap_err()
                    .contains("accept the textured assembly")
            );
            assert_eq!(preview(&pin).unwrap().triangles, 3);
            assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
            assert!(!Route::open(&dir).unwrap().assembly_accepted());
            assert!(
                accept_textured_assembly(
                    &restored_view.root,
                    &restored_view.project,
                    &view.card,
                    &view.source,
                    &pin
                )
                .is_err()
            );
            for art in [&proof_file, &preview_file, &output] {
                let file = art.path(&dir);
                let good = fs::read(&file).unwrap();
                fs::write(&file, vec![0; good.len()]).unwrap();
                assert!(preview(&pin).is_err());
                assert!(accept(&pin).is_err());
                assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
                fs::write(file, good).unwrap();
            }
            let mut unrelated = json.clone();
            proof["sourceHashes"][&run.groups[0].id] = json!(manifest.sha256);
            unrelated["assembly"]["assemblies"][0]["proof"] = json!(stored(
                "wrong-proof.json",
                &serde_json::to_vec(&proof).unwrap(),
                None
            ));
            fs::write(dir.join(INDEX), serde_json::to_vec(&unrelated).unwrap()).unwrap();
            let mismatched = Route::open(&dir).unwrap();
            let wrong_pin = mismatched
                .assembly_review(&view.root, &view.project, &view.card)
                .unwrap();
            assert!(accept(&pin).is_err());
            assert!(
                accept(&wrong_pin)
                    .unwrap_err()
                    .contains("does not match the exact textured assembly")
            );
            fs::write(dir.join(INDEX), before).unwrap();
            let reviewed = accept(&pin).unwrap();
            assert!(reviewed.assembly_accepted() && reviewed.fitted().is_none());
            assert_eq!(Route::open(&dir).unwrap(), reviewed);
            assert!(accept(&pin).is_err());
            assert!(
                reviewed
                    .advance(&dir, &view.source)
                    .unwrap_err()
                    .contains("head-fit candidate")
            );
            let proof_path = proof_file.path(&dir);
            let good = fs::read(&proof_path).unwrap();
            fs::write(&proof_path, vec![0; good.len()]).unwrap();
            assert!(
                reviewed
                    .fit_head(&dir, FitTransform::default())
                    .unwrap_err()
                    .contains("proof checksum")
            );
            fs::write(&proof_path, good).unwrap();
            // Disposable post-rig state. The repair is a single revision and
            // retires active pointers without unlinking any accepted bytes.
            let review_index = fs::read(dir.join(INDEX)).unwrap();
            let fit_model = stored("old-fitted.blend", b"old body and head alignment", None);
            let fit_proof = stored("old-fit-report.json", b"{\"test\":\"old-fit\"}", None);
            let mut rig_state = serde_json::to_value(&reviewed).unwrap();
            rig_state["completed"] = json!(11);
            rig_state["assembly"]["fits"] = json!([{
                "assembly":0,"model":fit_model,"preview":preview_file,"proof":fit_proof,
            }]);
            rig_state["assembly"]["fit"] = json!(0);
            let binary = |marker: u8| {
                let mut bytes = b"Kaydara FBX Binary  \x00\x1a\x00".to_vec();
                bytes.resize(80, marker);
                bytes
            };
            let mesh_bytes = binary(20);
            let mesh = stored("rig-source.fbx", &mesh_bytes, None);
            let rig_report = stored("old-rig-geometry.json", b"{\"test\":\"geometry\"}", None);
            rig_state["rig"] = json!({"sources":[{
                "mesh":mesh,"baseline":fit_model,"geometry":rig_report,"surface":rig_report,
                "fit":fit_model.sha256,"fit_report":fit_proof.sha256,"partition":manifest.sha256,
                "triangles":3,"groups":3,
            }],"source":0,"handoffs":[],"handoff":null});
            fs::write(dir.join(INDEX), serde_json::to_vec(&rig_state).unwrap()).unwrap();
            let entered = Route::open(&dir).unwrap();
            assert!(entered.assembly_accepted() && entered.fitted().is_some());
            assert!(entered.rig_source().is_some());
            // Create, copy, and explicitly continue a local manual-rig package.
            let entered_bytes = fs::read(dir.join(INDEX)).unwrap();
            let first_dest = tempfile::tempdir().unwrap();
            let second_dest = tempfile::tempdir().unwrap();
            assert!(
                entered
                    .advance(&dir, &view.source)
                    .unwrap_err()
                    .contains("rig package first")
            );
            let (pending, first) = entered.handoff(&dir, first_dest.path()).unwrap();
            assert_eq!(
                (pending.completed, pending.revision),
                (11, entered.revision + 1)
            );
            let reloaded = Route::open(&dir).unwrap();
            assert_eq!(reloaded, pending);
            let before_copy = fs::read(dir.join(INDEX)).unwrap();
            let (same, second) = reloaded.handoff(&dir, second_dest.path()).unwrap();
            assert_eq!(same, pending);
            assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before_copy);
            for name in ["rig-source.fbx", "handoff.json", "README.txt"] {
                assert_eq!(
                    fs::read(first.join(name)).unwrap(),
                    fs::read(second.join(name)).unwrap()
                );
            }
            let managed_receipt = pending.rig_handoff_receipt().unwrap();
            let proof = verify_saved_handoff(
                &view.root,
                &view.project,
                &view.card,
                pending.revision,
                &managed_receipt.sha256,
            )
            .unwrap();
            assert_eq!(proof["providerSubmissionVerified"], false);
            for art in [&mesh, &rig_report, managed_receipt] {
                let at = art.path(&dir);
                let good = fs::read(&at).unwrap();
                fs::write(&at, vec![0; good.len()]).unwrap();
                let refuse = tempfile::tempdir().unwrap();
                assert!(pending.handoff(&dir, refuse.path()).is_err());
                assert_eq!(refuse.path().read_dir().unwrap().count(), 0);
                assert!(pending.advance(&dir, &view.source).is_err());
                assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before_copy);
                fs::write(at, good).unwrap();
            }
            let resumed = pending.advance(&dir, &view.source).unwrap();
            assert_eq!(resumed.completed, 12);
            assert_eq!(resumed.rig_handoff_receipt(), Some(managed_receipt));
            assert_eq!(Route::open(&dir).unwrap(), resumed);
            assert!(pending.advance(&dir, &view.source).is_err());
            let resumed_bytes = fs::read(dir.join(INDEX)).unwrap();
            let files = tempfile::tempdir().unwrap();
            let a_path = files.path().join("first-return.fbx");
            let b_path = files.path().join("other-return.fbx");
            let ascii_path = files.path().join("wrong.fbx");
            let upload_path = files.path().join("mesh-only-upload.fbx");
            fs::write(&a_path, binary(31)).unwrap();
            fs::write(&b_path, binary(42)).unwrap();
            fs::write(&ascii_path, b"not binary FBX").unwrap();
            fs::write(&upload_path, &mesh_bytes).unwrap();
            assert!(resumed.capture_rig_return(&dir, &ascii_path).is_err());
            assert!(
                resumed
                    .capture_rig_return(&dir, &upload_path)
                    .unwrap_err()
                    .contains("mesh-only upload")
            );
            let bad_ext = files.path().join("wrong.glb");
            fs::write(&bad_ext, binary(50)).unwrap();
            assert!(
                resumed
                    .capture_rig_return(&dir, &bad_ext)
                    .unwrap_err()
                    .contains("binary FBX")
            );
            assert_eq!(fs::read(dir.join(INDEX)).unwrap(), resumed_bytes);
            let imported = file_rig_return(
                &view.root,
                &view.project,
                &view.card,
                resumed.revision,
                &view.source,
                &a_path,
            )
            .unwrap();
            assert_eq!(
                (imported.completed, imported.revision),
                (12, resumed.revision + 1)
            );
            assert!(imported.returned_rig().is_none());
            assert!(imported.advance(&dir, &view.source).is_err());
            let a = imported.staged_rig_fbx().unwrap().clone();
            assert_eq!(fs::read(a.path(&dir)).unwrap(), binary(31));
            assert_eq!(fs::read(&a_path).unwrap(), binary(31));
            let restarted = Route::open(&dir).unwrap();
            assert_eq!(restarted, imported);
            assert_eq!(
                restarted.capture_rig_return(&dir, &a_path).unwrap(),
                restarted
            );
            assert!(
                file_rig_return(
                    &view.root,
                    &view.project,
                    &view.card,
                    resumed.revision,
                    &view.source,
                    &b_path
                )
                .is_err()
            );
            let receipt_path = managed_receipt.path(&dir);
            let receipt_bytes = fs::read(&receipt_path).unwrap();
            fs::write(&receipt_path, vec![0; receipt_bytes.len()]).unwrap();
            let before = fs::read(dir.join(INDEX)).unwrap();
            assert!(restarted.capture_rig_return(&dir, &b_path).is_err());
            assert!(
                restarted
                    .verify_staged_rig(&dir, &a.sha256)
                    .unwrap_err()
                    .contains("receipt failed")
            );
            assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
            fs::write(&receipt_path, &receipt_bytes).unwrap();

            let a_store = a.path(&dir);
            fs::write(&a_store, binary(62)).unwrap();
            assert!(
                restarted
                    .verify_staged_rig(&dir, &a.sha256)
                    .unwrap_err()
                    .contains("returned FBX failed")
            );
            assert!(restarted.capture_rig_return(&dir, &a_path).is_err());
            assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
            fs::write(&a_store, binary(31)).unwrap();
            let second = restarted.capture_rig_return(&dir, &b_path).unwrap();
            assert_ne!(second.staged_rig_fbx(), Some(&a));
            assert!(second.returned_rig().is_none());
            assert_eq!(second.completed, 12);
            assert_eq!(fs::read(&a_store).unwrap(), binary(31));
            assert_eq!(fs::read(&b_path).unwrap(), binary(42));
            assert!(
                second
                    .verify_staged_rig(&dir, &a.sha256)
                    .unwrap_err()
                    .contains("FBX changed")
            );
            assert!(
                restarted
                    .verify_staged_rig(&dir, &a.sha256)
                    .unwrap_err()
                    .contains("Production changed")
            );
            assert!(
                restore_rig_return(
                    &view.root,
                    "project-Other",
                    &view.card,
                    second.revision,
                    &view.source,
                    &a.sha256
                )
                .is_err()
            );
            let saved = Route::backup_paths(&dir).unwrap();
            assert!(
                saved.contains(&a_store)
                    && saved.contains(&second.staged_rig_fbx().unwrap().path(&dir))
            );
            let rr = second.staged_rig_fbx().unwrap();
            let rs = second.rig_source().unwrap();
            let pin = |expected: &str, revision| {
                audit_rig_return(
                    &view.root,
                    &view.project,
                    &view.card,
                    revision,
                    &view.source,
                    expected,
                )
            };
            assert!(
                pin(&a.sha256, second.revision)
                    .unwrap_err()
                    .contains("Restore materials")
            );
            let restored_model = stored(
                "restored-rig.blend",
                b"synthetic material restoration",
                None,
            );
            let mut proof = json!({
                "schemaVersion":1,"mode":"restore-rig-materials","ok":true,"autoexec":"disabled","blenderVersion":"5.3.0",
                "inputHashes":[rr.sha256],"sourceHashes":{"rigged":rr.sha256},"baselineHash":rs.baseline.sha256,
                "geometryCorrespondenceProven":true,"mappedFaceCount":rs.triangles,"rigWeightsActionsPreserved":true,
                "baselineCornerNormalsRestored":true,"tolerance":0.00001,"maxPositionError":0.0,
                "rigCoreBeforeHash":a.sha256,"rigCoreAfterHash":a.sha256,
                "globalAlignment":{"rotationGuessed":false},"restoredSurfaceHashes":{"head":a.sha256},
                "restorationBinding":{"submission":1,"fromRevision":second.revision,"rawFbxSha256":rr.sha256,
                    "modelSha256":restored_model.sha256,"handoffSha256":managed_receipt.sha256,"rigSourceSha256":rs.mesh.sha256,
                    "fitSha256":fit_model.sha256,"fitReportSha256":fit_proof.sha256,"partitionSha256":manifest.sha256,
                    "geometryBaselineSha256":rs.geometry.sha256,"surfaceBaselineSha256":rs.surface.sha256}
            });
            let evidence = stored(
                "rig-material-mapping.json",
                &serde_json::to_vec(&proof).unwrap(),
                None,
            );
            let mut mr = serde_json::to_value(&second).unwrap();
            mr["rig"]["returned"]["restored"] = json!(0);
            mr["rig"]["returned"]["restorations"] = json!([{"model":restored_model,"proof":evidence,
                "submission":1,"from_revision":second.revision}]);
            let original = fs::read(dir.join(INDEX)).unwrap();
            let commit_revision = second.revision + 1;
            {
                let _guard = second.guard(&dir).unwrap();
                for origin in [commit_revision, commit_revision + 1] {
                    let mut bad = mr.clone();
                    bad["rig"]["returned"]["restorations"][0]["from_revision"] = json!(origin);
                    let mut bad_draft: Route = serde_json::from_value(bad.clone()).unwrap();
                    assert_eq!(
                        bad_draft.save(&dir).unwrap_err(),
                        "Malformed saved material restoration."
                    );
                    assert_eq!(bad_draft.revision, second.revision);
                    bad["revision"] = json!(commit_revision);
                    let bad_index = serde_json::to_vec(&bad).unwrap();
                    assert_eq!(
                        Route::from_stream(&bad_index[..]).unwrap_err(),
                        "Malformed saved material restoration."
                    );
                }
                let mut malformed = mr.clone();
                malformed["rig"]["returned"]["restorations"][0]["proof"]["extension"] =
                    json!("fbx");
                let mut bad_draft: Route = serde_json::from_value(malformed).unwrap();
                assert_eq!(
                    bad_draft.save(&dir).unwrap_err(),
                    "Malformed saved material restoration."
                );
                assert_eq!(fs::read(dir.join(INDEX)).unwrap(), original);
                let mut write: Route = serde_json::from_value(mr).unwrap();
                write.save(&dir).unwrap();
                assert_eq!(write.revision, commit_revision);
            }
            let restored = Route::open(&dir).unwrap();
            let mr = serde_json::to_value(&restored).unwrap();
            assert_eq!(restored.revision, commit_revision);
            assert_eq!(
                mr["rig"]["returned"]["restorations"][0]["from_revision"],
                second.revision
            );
            let package = restored.rig_restoration().unwrap();
            let indexed = Route::backup_paths(&dir).unwrap();
            for a in [&package.model, &package.proof] {
                let path = a.path(&dir);
                assert!(indexed.contains(&path));
                assert!(a.matches(&fs::read(path).unwrap()));
            }
            let unchanged = fs::read(dir.join(INDEX)).unwrap();
            assert_eq!(restored.completed, 12);
            assert!(restored.returned_rig().is_none());
            assert!(restored.advance(&dir, &view.source).is_err());
            assert_eq!(
                restore_rig_return(
                    &view.root,
                    &view.project,
                    &view.card,
                    restored.revision,
                    &view.source,
                    &rr.sha256
                )
                .unwrap(),
                restored
            );
            for (art, error) in [
                (&evidence, "Material mapping proof failed"),
                (&restored_model, "Restored rig BLEND failed"),
            ] {
                let path = art.path(&dir);
                let good = fs::read(&path).unwrap();
                fs::write(&path, vec![0; good.len()]).unwrap();
                assert!(
                    pin(&evidence.sha256, restored.revision)
                        .unwrap_err()
                        .contains(error)
                );
                assert_eq!(fs::read(dir.join(INDEX)).unwrap(), unchanged);
                fs::write(path, good).unwrap();
            }
            proof["restorationBinding"]["rawFbxSha256"] = json!(a.sha256);
            let unrelated = stored(
                "unrelated-rig-mapping.json",
                &serde_json::to_vec(&proof).unwrap(),
                None,
            );
            let mut wrong = mr.clone();
            wrong["rig"]["returned"]["restorations"][0]["proof"] = json!(unrelated);
            fs::write(dir.join(INDEX), serde_json::to_vec(&wrong).unwrap()).unwrap();
            assert!(
                pin(&unrelated.sha256, restored.revision)
                    .unwrap_err()
                    .contains("does not bind")
            );
            fs::write(dir.join(INDEX), unchanged).unwrap();
            let third = restored.capture_rig_return(&dir, &a_path).unwrap();
            assert!(third.rig_restoration().is_none() && third.returned_rig().is_none());
            assert!(pin(&evidence.sha256, third.revision).is_err());
            assert!(
                Route::backup_paths(&dir)
                    .unwrap()
                    .contains(&restored_model.path(&dir))
            );
            fs::write(dir.join(INDEX), resumed_bytes).unwrap();
            // Old completed routes used this same shape without a new flag.
            let pending_json = serde_json::to_value(&pending).unwrap();
            let mut full = pending_json.clone();
            full["rig"]["handoffs"] = json!(vec![pending_json["rig"]["handoffs"][0].clone(); 12]);
            full["rig"]["handoff"] = json!(11);
            fs::write(dir.join(INDEX), serde_json::to_vec(&full).unwrap()).unwrap();
            let at_cap = Route::open(&dir).unwrap();
            let (copy, exported) = at_cap.handoff(&dir, second_dest.path()).unwrap();
            assert_eq!(copy, at_cap);
            assert_eq!(
                fs::read(exported.join("handoff.json")).unwrap(),
                fs::read(first.join("handoff.json")).unwrap()
            );
            assert_eq!(serde_json::to_value(&copy).unwrap()["rig"]["handoff"], 11);

            let mut changed = pending_json.clone();
            let newer = stored(
                "second-rig-source.fbx",
                b"new verified rig-source geometry bytes",
                None,
            );
            let mut source = changed["rig"]["sources"][0].clone();
            source["mesh"] = json!(newer);
            changed["rig"]["sources"]
                .as_array_mut()
                .unwrap()
                .push(source);
            changed["rig"]["source"] = json!(1);
            changed["rig"]["handoff"] = Value::Null;
            fs::write(dir.join(INDEX), serde_json::to_vec(&changed).unwrap()).unwrap();
            let changed = Route::open(&dir).unwrap();
            let (next, dest_new) = changed.handoff(&dir, first_dest.path()).unwrap();
            assert_eq!(next.completed, 11);
            assert_ne!(next.rig_handoff_receipt(), Some(managed_receipt));
            assert_eq!(serde_json::to_value(&next).unwrap()["rig"]["handoff"], 1);
            assert!(newer.matches(&fs::read(dest_new.join("rig-source.fbx")).unwrap()));
            fs::write(dir.join(INDEX), entered_bytes).unwrap();

            let files = Route::backup_paths(&dir).unwrap();
            let repaired = entered.repair_head_fit(&dir).unwrap();
            assert_eq!(
                (repaired.completed, repaired.revision),
                (9, entered.revision + 1)
            );
            assert!(repaired.assembly_accepted() && repaired.fitted().is_none());
            assert!(repaired.rig_source().is_none());
            assert_eq!(repaired.assembly(), entered.assembly());
            assert_eq!(repaired.return_approvals, entered.return_approvals);
            assert_eq!(repaired.items, entered.items);
            let retained = serde_json::to_value(&repaired).unwrap();
            assert_eq!(retained["assembly"]["fits"], rig_state["assembly"]["fits"]);
            assert_eq!(retained["rig"]["sources"], rig_state["rig"]["sources"]);
            assert_eq!(Route::backup_paths(&dir).unwrap(), files);
            for a in [&mesh, &fit_model, &fit_proof, &rig_report] {
                assert!(a.matches(&fs::read(a.path(&dir)).unwrap()));
            }
            assert_eq!(Route::open(&dir).unwrap(), repaired);
            assert!(entered.repair_head_fit(&dir).is_err());
            assert!(repaired.repair_head_fit(&dir).is_err());
            assert!(
                repaired
                    .prepare_rig_source(&dir)
                    .unwrap_err()
                    .contains("Approve the fitted assembly")
            );
            assert!(
                repaired
                    .advance(&dir, &view.source)
                    .unwrap_err()
                    .contains("head-fit candidate")
            );

            // Simulate Blender having produced a new verified fit. Publishing
            // the candidate alone must still leave rig export disabled.
            let fresh_model = stored(
                "fresh-fitted.blend",
                b"new alignment for explicit review",
                None,
            );
            let fresh_report = stored("fresh-fit-report.json", br#"{"test":"fresh-fit"}"#, None);
            let mut candidate_index = retained.clone();
            candidate_index["assembly"]["fits"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "assembly":0,"model":fresh_model,"proof":fresh_report,"preview":preview_file,
                }));
            candidate_index["assembly"]["fit"] = json!(1);
            fs::write(
                dir.join(INDEX),
                serde_json::to_vec(&candidate_index).unwrap(),
            )
            .unwrap();
            let fresh = Route::open(&dir).unwrap();
            assert_eq!(fresh.completed, 9);
            assert!(fresh.prepare_rig_source(&dir).is_err());
            assert_eq!(fresh.fitted().unwrap().model, fresh_model);
            let confirmed = fresh.advance(&dir, &view.source).unwrap();
            assert_eq!(confirmed.completed, 10);
            assert_eq!(confirmed.fitted().unwrap().model, fresh_model);
            assert!(confirmed.assembly_accepted());
            assert!(confirmed.rig_source().is_none());

            // A completed pre-receipt route can repair, but gets no invented
            // assembly acceptance in the new active phase.
            rig_state["assembly"]
                .as_object_mut()
                .unwrap()
                .remove("approval");
            fs::write(dir.join(INDEX), serde_json::to_vec(&rig_state).unwrap()).unwrap();
            let legacy = Route::open(&dir).unwrap().repair_head_fit(&dir).unwrap();
            assert!(!legacy.assembly_accepted());
            assert!(legacy.assembly().is_some() && legacy.fitted().is_none());
            assert!(
                legacy
                    .fit_head(&dir, FitTransform::default())
                    .unwrap_err()
                    .contains("accept the textured assembly")
            );
            fs::write(dir.join(INDEX), review_index).unwrap();

            let new = dest.path().join("assembly-approval-replacement.glb");
            fs::write(&new, textured_triangle([25, 91, 79])).unwrap();
            let changed = reviewed.ingest(&dir, head_return, &new).unwrap();
            assert!(!changed.assembly_accepted() && changed.assembly().is_none());
            assert!(changed.return_accepted(body_return));
            assert_eq!(
                serde_json::to_value(&changed).unwrap()["assembly"]["assemblies"][0]["model"],
                json!(output)
            );
            assert!(output.matches(&fs::read(output.path(&dir)).unwrap()));
            fs::write(dir.join(INDEX), snapshot).unwrap();
        }

        let reject = |pin: &ReturnReview| {
            reject_texture_return(&view.root, &view.project, &view.card, &view.source, pin)
        };
        assert!(reject(&accepted.return_review(head_return).unwrap()).is_err());
        let candidate_file = dest.path().join("head-rejected.glb");
        let bytes = textured_triangle([200, 80, 19]);
        fs::write(&candidate_file, &bytes).unwrap();
        let pending = accepted.ingest(&dir, head_return, &candidate_file).unwrap();
        // Old Rust allowed starting an assembly from imported, unreviewed inputs.
        let mut old_json = serde_json::to_value(&pending).unwrap();
        old_json["assembly"] = json!({
            "assemblies": [{
                "model": &baseline, "proof": &manifest, "preview": pending.get(head_return).unwrap(),
                "mapped_faces": 1, "partition": &manifest.sha256,
                "inputs": (0..3).map(|i| &pending.get(Slot::Return(i)).unwrap().sha256).collect::<Vec<_>>(),
            }],
            "fits": [], "assembly": 0, "fit": null,
        });
        fs::write(dir.join(INDEX), serde_json::to_vec(&old_json).unwrap()).unwrap();
        let pending = Route::open(&dir).unwrap();
        assert!(pending.assembly().is_some());
        let pin = pending.rejectable_return(head_return).unwrap();
        let artifact = pending.get(head_return).unwrap();
        let managed = artifact.path(&dir);
        fs::write(&managed, vec![0; bytes.len()]).unwrap();
        assert!(reject(&pin).is_err());
        assert_eq!(Route::open(&dir).unwrap(), pending);
        fs::write(&managed, &bytes).unwrap();
        let rejected = reject(&pin).unwrap();
        assert!(reject(&pin).is_err());
        assert_eq!(rejected.completed, 9);
        assert_eq!(rejected.items, pending.items);
        assert!(rejected.assembly().is_none());
        assert_eq!(
            serde_json::to_value(&rejected).unwrap()["assembly"]["assemblies"],
            old_json["assembly"]["assemblies"]
        );
        assert_eq!(fs::read(&managed).unwrap(), bytes);
        let reopened = Route::open(&dir).unwrap();
        assert_eq!(reopened, rejected);
        assert!(reopened.get(head_return).is_none());
        assert_eq!(reopened.rejected_return(head_return), Some(artifact));
        assert!(reopened.return_accepted(body_return) && reopened.return_accepted(Slot::Return(2)));
        assert!(
            reopened
                .assemble(&dir)
                .unwrap_err()
                .contains("Import one textured GLB")
        );
        let mut received = reopened.ingest(&dir, head_return, &candidate_file).unwrap();
        assert_eq!(received.get(head_return), Some(artifact));
        let key = head_return.key();
        let last = received.items[&key].len() - 1;
        assert!(received.return_version_rejected(head_return, last - 1));
        assert!(!received.return_version_rejected(head_return, last));
        assert!(!received.return_accepted(head_return));
        assert!(received.return_accepted(body_return));
        let history = received
            .return_history_pin(head_return, last - 1, &view.root, &view.project, &view.card)
            .unwrap();
        assert!(
            received
                .return_history_pin(head_return, last, &view.root, &view.project, &view.card)
                .is_none()
        );
        let inspect_old = |pin: &ReturnHistory| {
            preview_return_history(&view.root, &view.project, &view.card, &view.source, pin)
        };
        let restore_old = |pin: &ReturnHistory| {
            restore_return_history(&view.root, &view.project, &view.card, &view.source, pin)
        };
        let snapshot = fs::read(dir.join(INDEX)).unwrap();
        assert_eq!(inspect_old(&history).unwrap().triangles, 1);
        assert!(
            restore_return_history(
                &restored_view.root,
                &restored_view.project,
                &view.card,
                &view.source,
                &history
            )
            .is_err()
        );
        assert!(
            preview_return_history(
                &view.root,
                &view.project,
                "character-WRONGX",
                &view.source,
                &history
            )
            .is_err()
        );
        fs::write(&managed, vec![0; bytes.len()]).unwrap();
        assert!(inspect_old(&history).is_err());
        assert!(restore_old(&history).is_err());
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), snapshot);
        fs::write(&managed, &bytes).unwrap();
        let old_pending = received.return_review(head_return).unwrap();
        let restored_return = restore_old(&history).unwrap();
        assert_eq!(restored_return.items[&key].len(), last + 2);
        assert_eq!(restored_return.get(head_return), Some(artifact));
        assert_eq!(restored_return.return_restores[&key][&(last + 1)], last - 1);
        assert!(restored_return.return_version_rejected(head_return, last - 1));
        assert!(!restored_return.return_version_rejected(head_return, last + 1));
        assert!(!restored_return.return_accepted(head_return));
        assert!(
            restored_return.return_accepted(body_return)
                && restored_return.return_accepted(Slot::Return(2))
        );
        assert!(inspect_old(&history).is_err());
        assert!(restore_old(&history).is_err());
        assert!(accept(&old_pending).is_err());
        assert_eq!(Route::open(&dir).unwrap(), restored_return);
        assert_eq!(fs::read(&managed).unwrap(), bytes);
        received = restored_return;
        while received.items[&key].len() < 7 {
            let step = received.items[&key].len() as u8;
            fs::write(&candidate_file, textured_triangle([step, 200, 80])).unwrap();
            received = received.ingest(&dir, head_return, &candidate_file).unwrap();
        }
        let seventh = reject(&received.rejectable_return(head_return).unwrap()).unwrap();
        let eighth = seventh.ingest(&dir, head_return, &candidate_file).unwrap();
        assert_eq!(eighth.items[&key].len(), 8);
        assert!(eighth.rejectable_return(head_return).is_none());
        let old = eighth
            .return_history_pin(head_return, 0, &view.root, &view.project, &view.card)
            .unwrap();
        assert!(inspect_old(&old).is_ok());
        assert!(restore_old(&old).is_err());
        let mut partition_changed = eighth.clone();
        partition_changed.floors.insert(key.clone(), 8);
        assert!(
            partition_changed
                .return_history(head_return)
                .next()
                .is_none()
        );
        assert!(
            partition_changed
                .return_history_pin(head_return, 0, &view.root, &view.project, &view.card)
                .is_none()
        );
        assert!(reject(&eighth.return_review(head_return).unwrap()).is_err());
        assert_eq!(
            accept(&eighth.return_review(head_return).unwrap())
                .unwrap()
                .items[&key]
                .len(),
            8
        );
        // Restore the earlier fixture state for the existing reopen assertions.
        fs::write(dir.join(INDEX), serde_json::to_vec(&complete).unwrap()).unwrap();

        let legacy = tempfile::tempdir().unwrap();
        let mut legacy_json = serde_json::to_value(&complete).unwrap();
        legacy_json
            .as_object_mut()
            .unwrap()
            .remove("texture_approvals");
        fs::write(legacy.path().join(INDEX), legacy_json.to_string()).unwrap();
        let old = Route::open(legacy.path()).unwrap();
        assert_eq!(old.completed, 9);
        assert!(!old.texture_accepted(front));
        let reopened = complete.reopen(&dir, 8).unwrap();
        assert!(!reopened.texture_accepted(front));
        assert!(reopened.handoff(&dir, dest.path()).is_err());

        // Exercise the real upstream reopen boundary; simulate only the
        // recomputed partition, not a Blender operation.
        let mut recomputed = reopened.reopen(&dir, 7).unwrap();
        assert_eq!(recomputed.floors[&front.key()], 3);
        group_state["runs"][0]["groups"]
            .as_array_mut()
            .unwrap()
            .swap(0, 1);
        group_state["runs"][0]["manifest"] = json!(stored("groups.json", br#"{"run":2}"#, None));
        recomputed.groups = serde_json::from_value(group_state).unwrap();
        recomputed.completed = 8;
        recomputed.items.get_mut(&front.key()).unwrap().extend([
            image("new-body-old.png", 150),
            image("new-body-current.png", 151),
        ]);
        recomputed.save(&dir).unwrap();
        view.revision = recomputed.revision;
        view.texture_group = Some("upper_body".into());
        let new_pin = view.texture_history_lineage(front).unwrap();
        assert_ne!(new_pin, front_pin);
        assert_eq!(
            recomputed
                .view_history(front)
                .map(|(i, _)| i)
                .collect::<Vec<_>>(),
            [3]
        );
        assert!(
            view.restore_view_version(front, 0, &older.sha256, Some(&new_pin))
                .is_err()
        );
        let new_sha = &recomputed.items[&front.key()][3].sha256;
        assert!(
            view.restore_view_version(front, 3, new_sha, Some(&front_pin))
                .is_err()
        );
        assert_eq!(
            view.preview_view_version(front, 3, new_sha, Some(&new_pin))
                .unwrap()
                .0
                .get_pixel(0, 0)
                .0,
            [150, 51, 62, 255]
        );

        // Importing a replacement is an independent recovery path and does
        // not modify the old rejection. No rejection at the eighth entry.
        let new_manifest = recomputed.group_run().unwrap().manifest.sha256.clone();
        let newest = recomputed.get(front).unwrap().clone();
        let returned = view
            .reject_texture_version(front, 4, &newest.sha256, &new_manifest)
            .unwrap();
        let replacement = dir.join("replacement.png");
        image::RgbImage::from_pixel(24, 24, image::Rgb([241, 13, 30]))
            .save(&replacement)
            .unwrap();
        let loaded = returned.ingest(&dir, front, &replacement).unwrap();
        assert_eq!(loaded.get(front).unwrap().original, "replacement.png");
        assert!(loaded.texture_version_rejected(front, 4));
        let mut full = loaded.clone();
        let candidate = loaded.get(front).unwrap();
        full.items
            .get_mut(&front.key())
            .unwrap()
            .extend([candidate.clone(), candidate.clone()]);
        full.save(&dir).unwrap();
        view.revision = full.revision;
        assert!(
            view.reject_texture_version(front, 7, &candidate.sha256, &new_manifest)
                .is_err()
        );
        assert_eq!(Route::open(&dir).unwrap(), full);
    }

    #[test]
    fn color_version_preview_and_restore_use_exact_current_slot_and_bytes() {
        let (_temp, mut view, dir, source, source_bytes) = fixture();
        let front = view_slot("reference-head-front").unwrap();
        let other = view_slot("reference-body-back").unwrap();
        let depth = view_slot("depth-head-front").unwrap();
        let mut route = Route::open(&dir).unwrap();
        for (slot, r) in [(front, 33), (front, 111), (other, 160), (other, 222)] {
            let path = dir.join(format!("candidate-{r}.png"));
            image::RgbImage::from_pixel(24, 24, image::Rgb([r, 55, 83]))
                .save(&path)
                .unwrap();
            route = route.ingest(&dir, slot, &path).unwrap();
        }
        view.revision = route.revision;
        let index = 0;
        let earlier = &route.items[&front.key()][index];
        let other_sha = &route.items[&other.key()][0].sha256;
        let before = fs::read(dir.join(INDEX)).unwrap();
        assert!(
            view.preview_view_version(front, index, other_sha, None)
                .is_err()
        );
        assert!(
            view.restore_view_version(depth, index, &earlier.sha256, None)
                .is_err()
        );
        assert!(
            view.restore_view_version(other, index, &earlier.sha256, None)
                .is_err()
        );
        let preview = view
            .preview_view_version(front, index, &earlier.sha256, None)
            .unwrap()
            .0;
        assert_eq!(preview.get_pixel(0, 0).0, [33, 55, 83, 255]);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
        let path = earlier.path(&dir);
        let bytes = fs::read(&path).unwrap();
        let mut changed = bytes.clone();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(&path, &changed).unwrap();
        assert!(
            view.preview_view_version(front, index, &earlier.sha256, None)
                .is_err()
        );
        assert!(
            view.restore_view_version(front, index, &earlier.sha256, None)
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), changed);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
        fs::write(&path, &bytes).unwrap();
        fs::write(&source, &changed).unwrap();
        assert!(
            view.restore_view_version(front, index, &earlier.sha256, None)
                .is_err()
        );
        fs::write(&source, &source_bytes).unwrap();
        let restored = view
            .restore_view_version(front, index, &earlier.sha256, None)
            .unwrap();
        assert_eq!(restored.completed, 1);
        assert_eq!(restored.revision, route.revision + 1);
        assert_eq!(restored.get(front), Some(earlier));
        assert_eq!(restored.items[&front.key()][..2], route.items[&front.key()]);
        assert_eq!(restored.items[&other.key()], route.items[&other.key()]);
        assert_eq!(Route::open(&dir).unwrap(), restored);
        assert!(
            view.restore_view_version(front, index, &earlier.sha256, None)
                .is_err()
        );
        let mut restored = restored;
        restored.floors.insert(front.key(), 1);
        restored.save(&dir).unwrap();
        view.revision = restored.revision;
        assert_eq!(
            restored
                .view_history(front)
                .map(|(i, _)| i)
                .collect::<Vec<_>>(),
            vec![1]
        );
        assert!(
            view.preview_view_version(front, index, &earlier.sha256, None)
                .is_err()
        );
        assert!(
            view.restore_view_version(front, index, &earlier.sha256, None)
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn color_attachments_match_recipe_and_refuse_stale_or_changed_sets() {
        let (_temp, mut view, dir, original_path, original_bytes) = fixture();
        let front = view_slot("reference-head-front").unwrap();
        let right = view_slot("reference-head-right").unwrap();
        let back = view_slot("reference-head-back").unwrap();
        let body = view_slot("reference-body-front").unwrap();
        let depth = view_slot("depth-head-front").unwrap();
        let mut route = Route::open(&dir).unwrap();
        assert!(view.prepare_color_reference_files(depth, None).is_err());
        for (slot, value) in [(front, 13), (back, 19), (right, 33), (body, 56)] {
            let path = dir.join(format!("input-{value}.png"));
            image::RgbImage::from_pixel(24, 24, image::Rgb([value, 72, 110]))
                .save(&path)
                .unwrap();
            route = route.ingest(&dir, slot, &path).unwrap();
        }
        view.revision = route.revision;
        let index = fs::read(dir.join(INDEX)).unwrap();
        let scope = view.scope().unwrap();
        let inputs = load_inputs(&scope, &view.card, &route, &view.source).unwrap();
        let part = match front {
            Slot::View(part, ..) => part,
            _ => unreachable!(),
        };
        let anchor = inputs.anchor_for(part, &front.key()).unwrap();
        assert_ne!(anchor.slot_id.as_deref(), Some(front.key().as_str()));
        assert_ne!(anchor.slot_id.as_deref(), Some(body.key().as_str()));
        assert!(
            serde_json::to_value(anchor)
                .unwrap()
                .get("localPath")
                .is_none()
        );
        let output = view.prepare_color_reference_files(front, None).unwrap().0;
        assert_eq!(output.files.len(), 2);
        assert_eq!(fs::read(&output.files[0].1).unwrap(), original_bytes);
        assert_eq!(
            fs::read(&output.files[1].1).unwrap(),
            fs::read(&anchor.local_path).unwrap()
        );
        assert_eq!(
            output.files[1].0,
            format!("Color anchor · {}", anchor.slot_id.as_ref().unwrap())
        );
        assert_eq!(output.directory.read_dir().unwrap().count(), 2);
        assert_eq!(
            view.prepare_color_reference_files(front, Some(&output.lineage))
                .unwrap()
                .0,
            output
        );
        assert_eq!(
            view.prepare_color_reference_files(body, None)
                .unwrap()
                .0
                .files
                .len(),
            1
        );
        assert!(
            view.prepare_color_reference_files(front, Some("old"))
                .is_err()
        );
        let source = fs::read(&anchor.local_path).unwrap();
        fs::write(&anchor.local_path, b"changed").unwrap();
        assert!(
            view.prepare_color_reference_files(front, Some(&output.lineage))
                .is_err()
        );
        fs::write(&anchor.local_path, &source).unwrap();
        fs::write(&output.files[0].1, b"do not clobber").unwrap();
        assert!(view.prepare_color_reference_files(front, None).is_err());
        assert_eq!(fs::read(&output.files[0].1).unwrap(), b"do not clobber");
        assert_eq!(fs::read(&original_path).unwrap(), original_bytes);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), index);
    }

    #[test]
    fn depth_history_revalidates_gray_content_and_preserves_other_slots() {
        let (_temp, mut view, dir, _, _) = fixture();
        let depth = view_slot("depth-head-front").unwrap();
        let other = view_slot("depth-head-back").unwrap();
        let color = view_slot("reference-head-front").unwrap();
        let mut route = Route::open(&dir).unwrap();
        let color_path = dir.join("chromatic.png");
        image::RgbImage::from_pixel(32, 32, image::Rgb([255, 30, 15]))
            .save(&color_path)
            .unwrap();
        route = route.ingest(&dir, color, &color_path).unwrap();
        assert!(route.ingest(&dir, depth, &color_path).is_err());
        route = route.ingest(&dir, view_slot("reference-head-back").unwrap(), &color_path).unwrap();
        // A physically intact, correctly hashed legacy image is not
        // necessarily valid Depth. Keep it ahead of the genuinely bound maps.
        let invalid = route.get(color).unwrap().clone();
        route.items.entry(depth.key()).or_default().push(invalid.clone());
        route.save(&dir).unwrap();
        for (slot, salt) in [(depth, 0), (depth, 31), (other, 49)] {
            let path = dir.join(format!("map-{salt}.png"));
            image::GrayImage::from_fn(32, 32, |x, _| image::Luma([(x as u8) * 4 + salt]))
                .save(&path)
                .unwrap();
            route = route.ingest(&dir, slot, &path).unwrap();
        }
        view.revision = route.revision;
        let valid = route.items[&depth.key()][1].clone();
        let before = fs::read(dir.join(INDEX)).unwrap();
        let err = view
            .preview_view_version(depth, 0, &invalid.sha256, None)
            .unwrap_err();
        assert!(err.contains("non-flat grayscale"));
        assert!(
            view.restore_view_version(depth, 0, &invalid.sha256, None)
                .is_err()
        );
        assert!(
            view.preview_view_version(other, 1, &valid.sha256, None)
                .is_err()
        );
        let preview = view
            .preview_view_version(depth, 1, &valid.sha256, None)
            .unwrap()
            .0;
        assert_eq!(preview.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
        let revised = view
            .restore_view_version(depth, 1, &valid.sha256, None)
            .unwrap();
        assert_eq!(revised.completed, 1);
        assert_eq!(revised.revision, route.revision + 1);
        assert_eq!(revised.get(depth), Some(&valid));
        assert_eq!(revised.items[&other.key()], route.items[&other.key()]);
        assert_eq!(revised.items[&color.key()], route.items[&color.key()]);
        assert_eq!(Route::open(&dir).unwrap(), revised);
    }

    #[test]
    fn depth_attachment_pair_is_exact_reusable_and_never_clobbers() {
        let (_temp, mut view, dir, original_source, original) = fixture();
        let front = view_slot("reference-head-front").unwrap();
        let exact = view_slot("depth-head-front").unwrap();
        let missing = view_slot("depth-head-back").unwrap();
        let parent = dir.join("manual-references");
        assert!(view.prepare_depth_reference_files(exact).is_err());
        assert!(view.prepare_depth_reference_files(front).is_err());
        assert!(!parent.exists());

        let input = dir.join("input.png");
        image::RgbImage::from_pixel(24, 24, image::Rgb([33, 72, 110]))
            .save(&input)
            .unwrap();
        let route = Route::open(&dir)
            .unwrap()
            .ingest(&dir, front, &input)
            .unwrap();
        view.revision = route.revision;
        let route_file = dir.join(INDEX);
        let before = fs::read(&route_file).unwrap();
        let source = route.get(front).unwrap().path(&dir);
        let source_bytes = fs::read(&source).unwrap();
        assert!(view.prepare_depth_reference_files(missing).is_err());
        assert!(!parent.exists());
        let pack = view.prepare_depth_reference_files(exact).unwrap().0;
        assert_eq!(fs::read(&pack.color).unwrap(), source_bytes);
        assert_eq!(fs::read(&pack.style).unwrap(), DEPTH_STYLE);
        assert_eq!(pack.directory.parent(), Some(parent.as_path()));
        assert_eq!(view.prepare_depth_reference_files(exact).unwrap().0, pack);
        assert_eq!(parent.read_dir().unwrap().count(), 1);
        assert_eq!(fs::read(&route_file).unwrap(), before);

        // A corrupt pair never materializes a new reference directory or hands out old files.
        let mut corrupt = source_bytes.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        fs::write(&source, corrupt).unwrap();
        assert!(view.prepare_depth_reference_files(exact).is_err());
        assert_eq!(parent.read_dir().unwrap().count(), 1);
        fs::write(&source, &source_bytes).unwrap();
        fs::write(&pack.style, "Do not replace this file").unwrap();
        assert!(view.prepare_depth_reference_files(exact).is_err());
        assert_eq!(
            fs::read_to_string(&pack.style).unwrap(),
            "Do not replace this file"
        );
        assert_eq!(fs::read(&pack.color).unwrap(), source_bytes);

        let replacement = dir.join("replacement.png");
        image::RgbImage::from_pixel(24, 24, image::Rgb([60, 14, 28]))
            .save(&replacement)
            .unwrap();
        let next = route.ingest(&dir, front, &replacement).unwrap();
        assert!(view.prepare_depth_reference_files(exact).is_err());
        view.revision = next.revision;
        #[cfg(unix)]
        {
            let relocated = dir.join("relocated");
            let elsewhere = view.root.join("outside-card");
            fs::create_dir(&elsewhere).unwrap();
            fs::rename(&parent, &relocated).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &parent).unwrap();
            assert!(view.prepare_depth_reference_files(exact).is_err());
            assert_eq!(elsewhere.read_dir().unwrap().count(), 0);
            fs::remove_file(&parent).unwrap();
            fs::rename(&relocated, &parent).unwrap();
        }
        let new_pack = view.prepare_depth_reference_files(exact).unwrap().0;
        assert_ne!(new_pack.directory, pack.directory);
        assert_eq!(
            fs::read(new_pack.color).unwrap(),
            fs::read(replacement).unwrap()
        );
        assert_eq!(fs::read(new_pack.style).unwrap(), DEPTH_STYLE);
        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(fs::read(&original_source).unwrap(), original);
        assert_eq!(Route::open(&dir).unwrap(), next);
        assert_eq!(parent.read_dir().unwrap().count(), 2);
    }

    #[test]
    fn local_edit_starts_blank_and_preserves_history_without_mcp_overwrite() {
        let (_temp, mut context, dir, source, original) = fixture();
        let head = view_slot("reference-head-front").unwrap();
        let depth = view_slot("depth-head-front").unwrap();
        let a = "Цветной ракурс головы спереди.
Сохрани исходную форму волос.";
        let b = "Цветной ракурс головы прямо.
Сохрани точный силуэт лица.";
        let c = "Средняя яркость, мягкое освещение и ровный фон без деталей.";
        assert!(context.edit_target(depth).is_err());
        let blank = context.edit_target(head).unwrap();
        assert_eq!(blank.original, None);
        let before = fs::read(dir.join(INDEX)).unwrap();
        assert!(context.save_edit(&blank, "short").is_err());
        let mut tampered = original.clone();
        *tampered.last_mut().unwrap() ^= 1;
        fs::write(&source, &tampered).unwrap();
        assert!(context.save_edit(&blank, a).is_err());
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
        fs::write(&source, &original).unwrap();
        context.revision = context.save_edit(&blank, a).unwrap().revision;
        assert!(context.save_edit(&blank, b).is_err());
        let first = context.edit_target(head).unwrap();
        assert_eq!(first.original.as_deref(), Some(a));
        context.revision = context.save_edit(&first, b).unwrap().revision;

        let mut reopened = Route::open(&dir).unwrap();
        assert_eq!(reopened.manual_view_prompts[&head.key()][0].previous, [a]);
        assert_eq!(reopened.completed, 1);
        assert!(reopened.items.is_empty());
        let visible = context.visible().unwrap();
        assert_eq!(visible.current.len(), 1);
        assert_eq!(context.checked_copy(&visible.current[0]).unwrap().0, b);
        let before = fs::read(dir.join(INDEX)).unwrap();
        let attempt = save_manual_view_prompts(
            &context.root,
            &context.project,
            SaveViewPromptsRequest {
                project_id: context.project.clone(),
                id: context.card.clone(),
                expected_revision: context.revision,
                expected_source_sha256s: context.source.clone(),
                group_id: None,
                outputs: vec![ViewPromptInput {
                    slot_id: head.key(),
                    lineage_hash: first.lineage,
                    prompt: c.into(),
                }],
            },
        )
        .unwrap();
        assert_eq!(attempt["results"][0]["status"], "already-saved");
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);

        let paired = dir.join("paired.png");
        image::RgbImage::from_pixel(32, 32, image::Rgb([27, 38, 53]))
            .save(&paired)
            .unwrap();
        reopened = reopened.ingest(&dir, head, &paired).unwrap();
        context.revision = reopened.revision;
        let blank_depth = context.edit_target(depth).unwrap();
        assert_eq!(blank_depth.original, None);
        let saved = context.save_edit(&blank_depth, c).unwrap();
        context.revision = saved.revision;
        let depth_edit = context.edit_target(depth).unwrap();
        let replacement = dir.join("replacement.png");
        image::RgbImage::from_pixel(32, 32, image::Rgb([66, 55, 43]))
            .save(&replacement)
            .unwrap();
        let replaced = saved.ingest(&dir, head, &replacement).unwrap();
        assert!(context.save_edit(&depth_edit, a).is_err());
        context.revision = replaced.revision;
        assert!(context.save_edit(&depth_edit, a).is_err());
        assert_eq!(context.edit_target(depth).unwrap().original, None);
        assert_eq!(
            context.edit_target(head).unwrap().original.as_deref(),
            Some(b)
        );
        assert_eq!(replaced.manual_view_prompts[&depth.key()][0].prompt, c);
        assert_eq!(fs::read(source).unwrap(), original);
    }

    #[test]
    fn desktop_copy_is_bound_to_the_visible_slot_text_project_and_source() {
        let (_temp, mut context, dir, reference, bytes) = fixture();
        let root = context.root.clone();
        let (project, card) = ("project-ViewCopyTest", "character-AABBCC");
        let file = dir.join(INDEX);
        let scope = context.scope().unwrap();
        let route = scope.load().unwrap();
        let inputs = load_inputs(&scope, card, &route, &context.source).unwrap();
        let head = color_slot("reference-head-front").unwrap();
        let body = color_slot("reference-body-front").unwrap();
        let text = "Один ортографический вид.\nСохрани исходный цвет ткани.";
        let outputs = [head, body]
            .into_iter()
            .map(|slot| ViewPromptInput {
                slot_id: slot.key(),
                lineage_hash: recipe(project, card, slot, &inputs).unwrap().1,
                prompt: text.into(),
            })
            .collect();
        save_manual_view_prompts(
            &root,
            project,
            SaveViewPromptsRequest {
                project_id: project.into(),
                id: card.into(),
                expected_revision: 7,
                expected_source_sha256s: context.source.clone(),
                group_id: None,
                outputs,
            },
        )
        .unwrap();
        assert!(context.visible().is_err());
        context.revision = 8;
        let visible = context.visible().unwrap();
        assert_eq!(visible.current.len(), 2);
        let hit = visible
            .current
            .into_iter()
            .find(|p| p.slot == head)
            .unwrap();
        let wrong_slot = VisibleViewPrompt {
            slot: body,
            ..hit.clone()
        };
        assert!(context.checked_copy(&wrong_slot).is_err());
        let wrong_text = VisibleViewPrompt {
            text: format!("{text} altered"),
            ..hit.clone()
        };
        assert!(context.checked_copy(&wrong_text).is_err());
        let foreign = ViewPromptScope {
            project: "project-WrongProject".into(),
            ..context.clone()
        };
        assert!(foreign.checked_copy(&hit).is_err());
        let other_card = ViewPromptScope {
            card: "character-DDEEFF".into(),
            ..context.clone()
        };
        assert!(other_card.checked_copy(&hit).is_err());
        let before = fs::read(&file).unwrap();
        let (actual, guards) = context.checked_copy(&hit).unwrap();
        assert_eq!(actual, text);
        drop(guards);
        let mut changed = bytes.clone();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(&reference, changed).unwrap();
        assert!(context.checked_copy(&hit).is_err());
        assert!(context.visible().is_err());
        fs::write(&reference, &bytes).unwrap();
        assert_eq!(before, fs::read(&file).unwrap());
        assert_eq!(bytes, fs::read(&reference).unwrap());

        // The native Import/New version path supersedes the exact paired view.
        let depth = view_slot("depth-body-front").unwrap();
        let style = depth_style(DEPTH_STYLE).unwrap();
        let mut bad_style = DEPTH_STYLE.to_vec();
        *bad_style.last_mut().unwrap() ^= 1;
        assert!(depth_style(&bad_style).is_err());
        assert!(depth_style(b"unchanged route, not a PNG").is_err());

        let a = root.join("original-view.png");
        let b = root.join("replacement-view.png");
        for (path, rgb) in [(&a, [17, 34, 51]), (&b, [19, 51, 30])] {
            image::RgbImage::from_pixel(32, 32, image::Rgb(rgb))
                .save(path)
                .unwrap();
        }
        let route = Route::open(&dir).unwrap();
        let route = route.ingest(&dir, body, &a).unwrap();
        context.revision = route.revision;
        let scope = context.scope().unwrap();
        let old_pair = depth_pair(&scope, &route, depth).unwrap().unwrap();
        let (_, old_lineage) =
            depth_recipe(project, card, depth, &context.source, &old_pair, &style).unwrap();
        let request = |revision| SaveViewPromptsRequest {
            project_id: project.into(),
            id: card.into(),
            expected_revision: revision,
            expected_source_sha256s: context.source.clone(),
            group_id: None,
            outputs: vec![ViewPromptInput {
                slot_id: depth.key(),
                lineage_hash: old_lineage.clone(),
                prompt: text.into(),
            }],
        };
        let success = save_manual_view_prompts(&root, project, request(route.revision)).unwrap();
        assert_eq!(success["saved"], 1);
        let route = Route::open(&dir).unwrap();
        let live_context = ViewPromptScope {
            revision: route.revision,
            ..context.clone()
        };
        let visible = live_context.visible().unwrap();
        let depth_prompt = visible
            .current
            .into_iter()
            .find(|p| p.slot == depth)
            .unwrap();
        let wrong_slot = VisibleViewPrompt {
            slot: view_slot("depth-body-back").unwrap(),
            ..depth_prompt.clone()
        };
        assert!(live_context.checked_copy(&wrong_slot).is_err());
        assert_eq!(live_context.checked_copy(&depth_prompt).unwrap().0, text);

        let paired_path = route.get(body).unwrap().path(&dir);
        let clean_pair = fs::read(&paired_path).unwrap();
        let mut modified = clean_pair.clone();
        *modified.last_mut().unwrap() ^= 1;
        fs::write(&paired_path, modified).unwrap();
        assert!(live_context.checked_copy(&depth_prompt).is_err());
        let visible = live_context.visible().unwrap();
        assert!(visible.stale.contains(&depth));
        assert!(visible.current.iter().all(|p| p.slot != depth));
        fs::write(&paired_path, clean_pair).unwrap();

        let route = route.ingest(&dir, body, &b).unwrap();
        let failed = save_manual_view_prompts(&root, project, request(route.revision)).unwrap();
        assert_eq!(failed["results"][0]["status"], "stale-lineage");
        let read = manual_view_prompt_context(
            &root,
            project,
            ViewPromptContextRequest {
                project_id: project.into(),
                id: card.into(),
                expected_revision: route.revision,
                expected_source_sha256s: context.source.clone(),
                group_id: None,
                purpose: PromptPurpose::Depth,
            },
        )
        .unwrap();
        let active = read["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["slotId"] == depth.key())
            .unwrap();
        assert_eq!(active["state"], "ready");
        assert_ne!(active["lineageHash"], old_lineage);
        assert!(active["savedPrompt"].is_null());
        assert_eq!(route.manual_view_prompts[&depth.key()][0].prompt, text);
        assert_eq!(route.completed, 1);
        assert_eq!(route.items[&body.key()].len(), 2);

        // Both color rows stay current; only the superseded depth row is stale.
        let mut updated_context = context;
        updated_context.revision = route.revision;
        let visible = updated_context.visible().unwrap();
        assert_eq!(visible.current.len(), 2);
        assert_eq!(visible.stale, vec![depth]);
        assert!(updated_context.checked_copy(&depth_prompt).is_err());
        assert!(
            visible
                .current
                .iter()
                .all(|p| matches!(p.slot, Slot::View(.., false)))
        );
    }

    #[test]
    fn generator_text_does_not_accept_agent_wrappers() {
        let prompt = "Один ортографический вид со спины на нейтральном фоне.";
        assert_eq!(validate_prompt(&format!("  {prompt}\n ")), Ok(prompt));
        for bad in [
            "short",
            "AetherFlow stage request: include all agent context.",
            "{\"schemaVersion\":1,\"requestId\":123}",
            "A natural description followed by\n```\ncommands\n```",
            "Describe the body, then call imagegen with the whole setup.",
            "Describe the body and execute mcp__aetherflow_tools next.",
        ] {
            assert!(validate_prompt(bad).is_err(), "{bad}");
        }
        assert!(validate_prompt(&"a".repeat(MAX_PROMPT + 1)).is_err());
    }
}
