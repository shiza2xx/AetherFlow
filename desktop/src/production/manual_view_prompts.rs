//! Original manual-image-prompt behavior for native color slots only.
//! Prompts are inert text; this module never uses a generator or provider.
use super::{staged_return::Scope, *};
use crate::{characters, projects, viewer_inspect::same_object};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_PROMPT: usize = 20_000;
pub(crate) const MAX_VIEW_PROMPTS: usize = 8;
const MAX_PROMPT_HISTORY: usize = 4;
const MAX_REF_TOTAL: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedViewPrompt {
    recipe_sha256: String,
    prompt: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ViewPromptContextRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct SaveViewPromptsRequest {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    outputs: Vec<ViewPromptInput>,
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
}

struct PromptInputs {
    originals: Vec<PromptReference>,
    anchors: BTreeMap<Part, Vec<PromptReference>>,
}

impl PromptInputs {
    fn anchor_for(&self, part: Part, target: &str) -> Option<&PromptReference> {
        self.anchors
            .get(&part)?
            .iter()
            .find(|r| r.slot_id.as_deref() != Some(target))
    }
}

fn color_slot(slot: &str) -> Option<Slot> {
    slot_for(slot).filter(|s| matches!(s, Slot::View(.., false)))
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
        if self.manual_view_prompts.len() > MAX_VIEW_PROMPTS {
            return Err("Invalid manual view prompt history.".into());
        }
        for (slot, records) in &self.manual_view_prompts {
            let mut hashes = BTreeSet::new();
            if color_slot(slot).is_none()
                || records.is_empty()
                || records.len() > MAX_PROMPT_HISTORY
                || records.iter().any(|r| {
                    !valid_digest(&r.recipe_sha256)
                        || !hashes.insert(r.recipe_sha256.as_str())
                        || validate_prompt(&r.prompt) != Ok(r.prompt.as_str())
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
    })
}

fn load_inputs(scope: &Scope, id: &str, route: &Route, source: &[String]) -> R<PromptInputs> {
    if route.completed != 1 {
        return Err(
            "Open the active Color and depth views stage before preparing color prompts.".into(),
        );
    }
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
        return Err("Source artwork changed; reopen the color prompt context.".into());
    }
    let mut total = 0;
    let mut originals = Vec::new();
    for r in &card.references {
        let path = r.source(&scope.folder);
        if let Some(format) = path.extension().and_then(|e| e.to_str()).and_then(mime) {
            originals.push(reference(
                scope.root,
                &path,
                format,
                r.digest(),
                None,
                "original-source-art",
                None,
                &mut total,
            )?);
        }
    }
    if originals.is_empty() {
        return Err("The active character has no PNG, JPEG or WebP source artwork.".into());
    }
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
    Ok(PromptInputs { originals, anchors })
}

fn recipe(project: &str, id: &str, slot: Slot, inputs: &PromptInputs) -> R<(String, String)> {
    let Slot::View(part, _, false) = slot else {
        return Err("Choose an exact native color view slot.".into());
    };
    let recipe = digest(
        &serde_json::to_vec(&json!({
            "definitionVersion":1,"id":id,"slot":slot.key(),"purpose":"color",
            "originals":inputs.originals,"pendingAnchor":inputs.anchor_for(part, &slot.key()),
        }))
        .map_err(err)?,
    );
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

pub(crate) fn manual_color_prompt_context(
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
        targets.push(
            json!({"slotId":slot.key(),"part":part.key(),"view":face.key(),
            "purpose":"color","state":state,"lineageHash":lineage,"references":refs,
            "savedPrompt":prompt,"blocked":occupied}),
        );
    }
    if scope.load()? != route {
        return Err("The production revision changed during prompt context read.".into());
    }
    Ok(
        json!({"projectId":session,"characterId":req.id,"workflowRevision":route.revision,
        "stage":"views","targets":targets,"generationDispatched":false}),
    )
}

pub(crate) fn save_manual_color_prompts(
    root: &Path,
    session: &str,
    req: SaveViewPromptsRequest,
) -> R<Value> {
    if req.outputs.is_empty() || req.outputs.len() > MAX_VIEW_PROMPTS {
        return Err("Supply one to eight color-view prompt outputs.".into());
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
    let _locks = scope.lock_for_commit(&route)?;
    let inputs = load_inputs(&scope, &req.id, &route, &req.expected_source_sha256s)?;
    let mut seen = BTreeSet::new();
    let mut results = Vec::new();
    let mut saved_count = 0;
    for output in req.outputs {
        let id = output.slot_id;
        let key = color_slot(&id).map(Slot::key);
        let status = if let Some(slot) = color_slot(&id) {
            let (recipe, expected) = recipe(session, &req.id, slot, &inputs)?;
            if !seen.insert(slot.key()) {
                "duplicate"
            } else if output.lineage_hash != expected {
                "stale-lineage"
            } else if existing(&route, slot, &recipe).is_some() {
                "already-saved"
            } else if route.get(slot).is_some() {
                "occupied"
            } else if let Ok(prompt) = validate_prompt(&output.prompt) {
                let records = route.manual_view_prompts.entry(slot.key()).or_default();
                if records.len() >= MAX_PROMPT_HISTORY {
                    "history-full"
                } else {
                    records.push(SavedViewPrompt {
                        recipe_sha256: recipe,
                        prompt: prompt.into(),
                    });
                    saved_count += 1;
                    "saved"
                }
            } else {
                "invalid"
            }
        } else {
            // Do not echo arbitrary text or paths as a slot identifier.
            "stale-or-owner-mismatch"
        };
        results.push(json!({"slotId":key,"status":status}));
    }
    if saved_count > 0 {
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
mod tests {
    use super::*;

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
