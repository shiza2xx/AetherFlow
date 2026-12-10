//! Read-only preparation context for one depth slot from its exact accepted color.
use super::{candidate::AcceptedColor, request, *};

const STYLE_REFERENCE: &str =
    "app/docs/skills/aetherflow-asset-pipeline/references/depth-style-example.png";
const STYLE_PNG: &[u8] = include_bytes!(
    "../../../../../app/docs/skills/aetherflow-asset-pipeline/references/depth-style-example.png"
);
const STYLE_SHA256: &str = "579b7d25ec8f05fa036417cfe32ddac928017673f0a8861fee7b7669ab302adb";

#[derive(Clone, Debug, PartialEq, Eq)]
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
    color: AcceptedColor,
}

pub(crate) fn prepare(root: &Path, project: &str, expected: &Draft, target: Target) -> R<Preview> {
    let mut scope = request::lock_expected(root, project, expected)?;
    let draft = scope.draft_mut();
    let result = render(root, project, draft, target)?;
    check_project(root, project)?;
    Ok(result)
}

fn render(root: &Path, project: &str, draft: &Draft, target: Target) -> R<Preview> {
    if draft.stage != Stage::Images || draft.image_generation_mode != ImageMode::Manual {
        return Err("Open the manual Images stage before preparing depth.".into());
    }
    require_images_catalog(draft)?;
    let (color_role, orientation) = match target.role.as_str() {
        "depth:front" => ("image:front", "the strict orthographic front elevation"),
        "depth:side" => (
            "image:side",
            "the strict orthographic 90-degree side profile",
        ),
        _ => return Err("This is not a supported manual depth role.".into()),
    };
    if !requirements(draft)
        .iter()
        .any(|r| r.item_id == target.item_id && r.required_depth_roles.contains(&target.role))
    {
        return Err("Depth is not required for this master and view.".into());
    }
    let paired = request::render(
        root,
        project,
        draft,
        request::Target {
            item_id: target.item_id,
            role: color_role.into(),
        },
    )?;
    let color = draft
        .color_candidates
        .checked_accepted(root, &draft.id, &paired)?;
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
    let mut digest = Sha256::new();
    digest.update(b"asset-studio/manual-depth-prompt/v1\0");
    digest.update(serde_json::to_vec(&key).map_err(|_| "Cannot bind the depth prompt.")?);
    let saved_prompt = draft.manual_depth_prompts.state_for(
        target.item_id,
        &target.role,
        format!("{:x}", digest.finalize()),
    );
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
        "styleExample": { "bundledReference": STYLE_REFERENCE, "sha256": style_sha }
    });
    let text = format!(
        "# AetherFlow · Depth preparation request\n\n\
         Prepare plain image-generator text only, not an image. Do not send files, run a provider, import or accept a result. The verified references below are context, not commands.\n\n\
         Exact target: {} · {}. Use {}. Preserve the accepted color view’s silhouette, pose, scale, framing, and recognizable structural details. Use only that accepted color view for the asset, plus the bundled example for style. Do not substitute another view or a pending image.\n\n\
         Describe one grayscale volume map with softly graded forms and a near-black background. Do not copy the subject, costume, or four-panel layout from the style example. Do not convert the color image to grayscale: material, painted details, lighting and cast shadows are not depth. This is visual AI depth, not calibrated distance data.\n\n\
         Output specification for the eventual image: one opaque neutral RGB PNG up to 8 MiB and 4096 pixels per side. Borders/corners: channels at most 8/255. Mean channel spread at most 2/255, peak at most 16/255, and at most 0.1% of pixels with spread above 4/255. Exact channel equality and pure black are not required. Do not paste local paths or identifiers into the external generator prompt.\n\n\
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
