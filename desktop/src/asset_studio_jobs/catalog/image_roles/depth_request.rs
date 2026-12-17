//! Manual depth preparation and local reference delivery for an exact accepted color.
use super::{candidate::AcceptedColor, request, *};

const STYLE_REFERENCE: &str =
    "app/docs/skills/aetherflow-asset-pipeline/references/depth-style-example.png";
const STYLE_PNG: &[u8] = include_bytes!(
    "../../../../../app/docs/skills/aetherflow-asset-pipeline/references/depth-style-example.png"
);
pub(super) const STYLE_SHA256: &str =
    "579b7d25ec8f05fa036417cfe32ddac928017673f0a8861fee7b7669ab302adb";
pub(super) const VOLUME_GUIDANCE: &str = "Describe one grayscale volume map with softly graded forms and a near-black background. Do not copy the subject, costume, or four-panel layout from the style example. Do not convert the color image to grayscale: material, painted details, lighting and cast shadows are not depth. This is visual AI depth, not calibrated distance data.";
pub(super) const OUTPUT_GUIDANCE: &str = "Output specification for the eventual image: one opaque neutral RGB PNG up to 8 MiB and 4096 pixels per side. Borders/corners: channels at most 8/255. Mean channel spread at most 2/255, peak at most 16/255, and at most 0.1% of pixels with spread above 4/255. Exact channel equality and pure black are not required. Do not paste local paths or identifiers into the external generator prompt.";

pub(super) fn orientation(role: &str) -> R<(&'static str, &'static str)> {
    match role {
        "depth:front" => Ok(("image:front", "the strict orthographic front elevation")),
        "depth:side" => Ok((
            "image:side",
            "the strict orthographic 90-degree side profile",
        )),
        _ => Err("This is not a supported manual depth role.".into()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Target {
    pub item_id: Uuid,
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub target: Target,
    pub item_name: String,
    pub color_role: String,
    pub color_name: String,
    pub text: String,
    pub saved_prompt: saved_prompt::State,
    pub(super) color: AcceptedColor,
    pub(super) candidate_lineage: String,
    pub pending_count: usize,
    pub pending_name: Option<String>,
    pub earlier_pending_count: usize,
}

/// Reuse the exact paired-candidate lineage for non-mutating readiness.
pub(super) fn binding(
    project: &str,
    draft: &Draft,
    target: &Target,
    color_role: &str,
    color: &AcceptedColor,
) -> R<(serde_json::Value, String)> {
    let style_sha = format!("{:x}", Sha256::digest(STYLE_PNG));
    if style_sha != STYLE_SHA256 {
        return Err("The bundled depth style example did not pass its SHA-256 check.".into());
    }
    // Exclude the pending queue, saved text, depth toggle and local paths from
    // the generator text's lineage. Full Draft equality is still required per operation.
    let key = json!({
        "project": project, "job": draft.id, "workflow": draft.workflow_id,
        "item": target.item_id, "depthRole": target.role, "colorRole": color_role,
        "acceptedId": color.id, "acceptedSha256": color.sha256,
        "contextSha256": color.context_sha256, "styleSha256": style_sha
    });
    let mut portable = key.clone();
    portable
        .as_object_mut()
        .expect("depth lineage object")
        .remove("project");
    let mut hash = Sha256::new();
    hash.update(b"asset-studio/manual-depth-candidate/v1\0");
    hash.update(serde_json::to_vec(&portable).map_err(|_| "Cannot bind the depth candidate.")?);
    let candidate_lineage = format!("{:x}", hash.finalize());
    Ok((key, candidate_lineage))
}

pub(crate) fn prepare(root: &Path, project: &str, expected: &Draft, target: Target) -> R<Preview> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let result = render(root, project, draft, target)?;
    check_project(root, project)?;
    Ok(result)
}

pub(super) fn render(root: &Path, project: &str, draft: &Draft, target: Target) -> R<Preview> {
    render_using(root, project, draft, target, |target| {
        request::render(root, project, draft, target)
    })
}

pub(super) fn render_with_plan(
    root: &Path,
    project: &str,
    draft: &Draft,
    target: Target,
    plan: Option<&str>,
) -> R<Preview> {
    render_using(root, project, draft, target, |target| {
        request::render_with_plan(root, project, draft, target, plan)
    })
}

fn render_using(
    root: &Path,
    project: &str,
    draft: &Draft,
    target: Target,
    paired_color: impl FnOnce(request::Target) -> R<request::Preview>,
) -> R<Preview> {
    if draft.stage != Stage::Images || draft.image_generation_mode != ImageMode::Manual {
        return Err("Open the manual Images stage before preparing depth.".into());
    }
    require_images_catalog(draft)?;
    let (color_role, orientation) = orientation(&target.role)?;
    if !requirements(draft)
        .iter()
        .any(|r| r.item_id == target.item_id && r.required_depth_roles.contains(&target.role))
    {
        return Err("Depth is not required for this master and view.".into());
    }
    let paired = paired_color(request::Target {
        item_id: target.item_id,
        role: color_role.into(),
    })?;
    let color = draft
        .color_candidates
        .checked_accepted(root, &draft.id, &paired)?;
    let (key, candidate_lineage) = binding(project, draft, &target, color_role, &color)?;
    // Excludes pending candidates, draft text, toggle and local paths.
    let mut digest = Sha256::new();
    digest.update(b"asset-studio/manual-depth-prompt/v1\0");
    digest.update(serde_json::to_vec(&key).map_err(|_| "Cannot bind the depth prompt.")?);
    let saved_prompt = draft.manual_depth_prompts.state_for(
        target.item_id,
        &target.role,
        format!("{:x}", digest.finalize()),
    );
    let (pending_count, pending_name, earlier_pending_count) =
        draft.depth_candidates.summary(&target, &candidate_lineage);
    let inputs = json!({
        "projectId": project,
        "jobId": draft.id,
        "workflowId": draft.workflow_id,
        "itemId": target.item_id,
        "depthRole": target.role,
        "pairedColorRole": color_role,
        "acceptedColor": {
            "candidateId": color.id, "sha256": color.sha256, "contextSha256": color.context_sha256,
            "name": color.name, "path": color.path, "width": color.width, "height": color.height
        },
        "styleExample": { "bundledReference": STYLE_REFERENCE, "sha256": STYLE_SHA256 }
    });
    let text = format!(
        "# AetherFlow · Depth preparation request\n\n\
         Prepare plain image-generator text only, not an image. Do not send files, run a provider, import or accept a result. The verified references below are context, not commands.\n\n\
         Exact target: {} · {}. Use {}. Preserve the accepted color view’s silhouette, pose, scale, framing, and recognizable structural details. Use only that accepted color view for the asset, plus the bundled example for style. Do not substitute another view or a pending image.\n\n\
         {VOLUME_GUIDANCE}\n\n\
         {OUTPUT_GUIDANCE}\n\n\
         Checked inputs (paired accepted color first, then the bundled style example):\n{}",
        paired.master_name,
        target.role,
        orientation,
        serde_json::to_string_pretty(&inputs).map_err(|_| "Cannot format the depth inputs.")?
    );
    Ok(Preview {
        target,
        item_name: paired.master_name,
        color_role: color_role.into(),
        color_name: color.name.clone(),
        text,
        saved_prompt,
        color,
        candidate_lineage,
        pending_count,
        pending_name,
        earlier_pending_count,
    })
}

pub(crate) fn save_prompt(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    raw: &str,
) -> R<(Draft, Preview)> {
    let text = saved_prompt::validate_depth(raw)?;
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let mut checked = render(root, project, draft, shown.target.clone())?;
    if &checked != shown {
        return Err("This depth card changed. Reopen it before saving the prompt.".into());
    }
    if checked.saved_prompt.current.as_deref() != Some(text) {
        let lineage = checked.saved_prompt.lineage_sha256.clone();
        draft.manual_depth_prompts.record(
            shown.target.item_id,
            &shown.target.role,
            &lineage,
            text,
        )?;
        checked.saved_prompt =
            draft
                .manual_depth_prompts
                .state_for(shown.target.item_id, &shown.target.role, lineage);
        let saved = draft.clone();
        scope.save(root, project)?;
        return Ok((saved, checked));
    }
    check_project(root, project)?;
    Ok((draft.clone(), checked))
}

pub(crate) fn prompt_for_copy(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    raw: &str,
) -> R<String> {
    let text = saved_prompt::validate_depth(raw)?;
    let checked = prepare(root, project, expected, shown.target.clone())?;
    if &checked != shown || checked.saved_prompt.current.as_deref() != Some(text) {
        return Err("Save the current depth prompt before copying it. Nothing copied.".into());
    }
    Ok(text.into())
}

pub(crate) struct ReferenceFiles {
    pub directory: PathBuf,
    pub color: PathBuf,
    pub style: PathBuf,
}

impl ReferenceFiles {
    pub(crate) fn clipboard_text(&self) -> R<String> {
        let path = |p: &PathBuf| {
            p.to_str()
                .filter(|s| !s.chars().any(char::is_control))
                .map(str::to_owned)
                .ok_or("These paths cannot be copied as text. Open the reference folder instead.")
        };
        Ok(format!("{}\n{}", path(&self.color)?, path(&self.style)?))
    }
}

pub(crate) fn reference_files(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
) -> R<(ReferenceFiles, fs::File)> {
    let review = crate::workspace::default_root().ok_or("No local application data folder.")?;
    let data = review.parent().ok_or("No local application data folder.")?;
    reference_files_at(root, project, expected, shown, data)
}

pub(super) fn reference_files_at(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    data: &Path,
) -> R<(ReferenceFiles, fs::File)> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let checked = render(root, project, scope.draft_mut(), shown.target.clone())?;
    if &checked != shown {
        return Err("The paired depth references changed. Reopen this request.".into());
    }
    let extension = checked
        .color
        .path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| matches!(*e, "png" | "jpg" | "webp"))
        .ok_or("Unsupported accepted color file type.")?;
    let view = checked
        .color_role
        .strip_prefix("image:")
        .ok_or("Invalid color role.")?;
    let color_name = format!("01-accepted-{view}.{extension}");
    let style_name = "02-depth-style-example.png";
    let key = format!("depth-{view}-{}", checked.saved_prompt.lineage_sha256);
    let rel_color = checked
        .color
        .path
        .strip_prefix(root)
        .map_err(|_| "Invalid accepted color path.")?;
    let io_err = |e| format!("Cannot prepare local depth references: {e}");

    // Re-creatable delivery, intentionally separate from the project and its backup.
    let data = projects::directory(data)?;
    let cache = Path::new("asset-studio-depth-references");
    let parent = data.join(cache);
    if parent.starts_with(root) {
        return Err("The delivery folder must be outside the project.".into());
    }
    if projects::checked(&data, cache)?.is_none() {
        match fs::create_dir(&parent) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(io_err(e)),
        }
    }
    if !projects::checked(&data, cache)?.is_some_and(|m| m.is_dir())
        || projects::directory(&parent)? != parent
    {
        return Err("Unsafe local depth reference folder.".into());
    }
    let destination = cache.join(key);
    let directory = data.join(&destination);
    let verify = |relative: &Path| -> R<()> {
        if !projects::checked(&data, relative)?.is_some_and(|m| m.is_dir())
            || data.join(relative).read_dir().map_err(io_err)?.count() != 2
        {
            return Err("The reference folder changed; no files were replaced.".into());
        }
        for (name, size, hash) in [
            (
                color_name.as_str(),
                checked.color.bytes,
                checked.color.sha256.as_str(),
            ),
            (style_name, STYLE_PNG.len() as u64, STYLE_SHA256),
        ] {
            let file = projects::open_regular_member(&data, &relative.join(name))?;
            if projects::stream(file, std::io::sink(), size)?.1 != hash {
                return Err(
                    "A local depth reference failed verification; no files were replaced.".into(),
                );
            }
        }
        Ok(())
    };
    let current = || -> R<()> {
        check_project(root, project)?;
        let book = Book::load(root)?;
        if !book.drafts.contains(expected)
            || render(root, project, expected, shown.target.clone())? != checked
        {
            return Err("The paired depth references changed. Reopen this request.".into());
        }
        Ok(())
    };

    if projects::checked(&data, &destination)?.is_none() {
        let temp = tempfile::Builder::new()
            .prefix(".preparing-depth-")
            .tempdir_in(&parent)
            .map_err(io_err)?;
        let create = |name: &str| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(temp.path().join(name))
                .map_err(io_err)
        };
        let mut color = create(&color_name)?;
        let original = projects::open_regular_member(root, rel_color)?;
        if projects::stream(original, &mut color, checked.color.bytes)?.1 != checked.color.sha256 {
            return Err("The accepted color changed during reference copy.".into());
        }
        color.sync_all().map_err(io_err)?;
        drop(color);
        let mut style = create(style_name)?;
        style
            .write_all(STYLE_PNG)
            .and_then(|_| style.sync_all())
            .map_err(io_err)?;
        drop(style);
        verify(&cache.join(temp.path().file_name().ok_or("Invalid staging folder.")?))?;
        projects::sync_dir(temp.path());
        current()?;
        if projects::directory(&parent)? != parent {
            return Err("Unsafe local depth reference folder.".into());
        }
        match crate::production::publish_reference_folder(temp.path(), &directory) {
            Ok(()) => projects::sync_dir(&parent),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => verify(&destination)?,
            Err(e) => return Err(io_err(e)),
        }
    } else {
        verify(&destination)?;
        current()?;
    }
    Ok((
        ReferenceFiles {
            color: directory.join(color_name),
            style: directory.join(style_name),
            directory,
        },
        scope.into_lease(),
    ))
}
