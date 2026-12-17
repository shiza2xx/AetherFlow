//! Separate saved external-generator text records for exact manual image slots.
use super::{
    model_inbox::exact_uuid,
    request::{self, Preview, Target},
    *,
};
use std::collections::BTreeMap;

pub(crate) const MAX_BYTES: usize = 20_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FrontTarget {
    item_id: String,
    role: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum PromptTarget {
    Front(FrontTarget),
    Batch(super::prompt_batch::Target),
}

pub(crate) fn status_mcp(
    root: &Path,
    project: &str,
    draft: &Draft,
    target: PromptTarget,
) -> R<Value> {
    match target {
        PromptTarget::Front(target) => status_front_mcp(root, project, draft, target),
        PromptTarget::Batch(target) => super::prompt_batch::status(root, project, draft, target),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FrontOutput {
    item_id: String,
    role: String,
    lineage_hash: String,
    prompt: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FrontSave {
    project_id: String,
    id: String,
    expected_job_revision: u64,
    expected_workflow_revision: u64,
    outputs: [FrontOutput; 1],
}

fn front_preview(
    root: &Path,
    project: &str,
    draft: &Draft,
    item_id: &str,
    role: &str,
) -> R<Preview> {
    if role != "image:front" {
        return Err("Only the exact image:front role is supported here.".into());
    }
    let item_id = exact_uuid(item_id)?;
    request::require_manual_context(draft)?;
    if !retained_items(draft)
        .iter()
        .any(|i| i.id == Some(item_id) && matches!(i.route, Route::Module | Route::SharedProp))
    {
        return Err(
            "Choose an exact module or shared-prop master in this job's accepted catalog.".into(),
        );
    }
    // Source/crop/plan readers are also used by the local UI. Do not forward
    // OS or filesystem diagnostics from those readers into Project MCP.
    let plan = request::verified_inputs(root, draft)
        .map_err(|_| "Could not verify the saved source, crop or accepted reference plan.")?;
    request::render_with_plan(
        root,
        project,
        draft,
        Target {
            item_id,
            role: role.into(),
        },
        plan.as_deref(),
    )
}

/// Read the exact lineage from a checked snapshot, not the UI's prepare path
/// that takes a lease. Never return the private preparation text or prompt.
pub(crate) fn status_front_mcp(
    root: &Path,
    project: &str,
    draft: &Draft,
    target: FrontTarget,
) -> R<Value> {
    let card = front_preview(root, project, draft, &target.item_id, &target.role)?;
    let status = if card.saved_prompt.current.is_some() {
        "current"
    } else if card.saved_prompt.stale {
        "stale"
    } else {
        "empty"
    };
    Ok(json!({"itemId":card.target.item_id,"role":card.target.role,
        "lineageHash":card.saved_prompt.lineage_sha256,"status":status}))
}

pub(crate) fn save_front_mcp(root: &Path, project: &str, req: FrontSave) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !valid_id(&req.id) {
        return Err("Choose an exact native Asset Studio draft ID.".into());
    }
    let [output] = req.outputs;
    let text = validate(&output.prompt)?;
    if !crate::characters::valid_digest(&output.lineage_hash) {
        return Err(
            "Supply the exact lineageHash from the current asset_job_get promptTarget.".into(),
        );
    }
    let mut scoped = request::lock_job(root, project, &req.id)?;
    let draft = scoped.draft_mut();
    if revision(draft, project, b"job") != req.expected_job_revision
        || revision(draft, project, b"workflow") != req.expected_workflow_revision
    {
        return Err("The asset job or workflow changed. Read asset_job_get again.".into());
    }
    let card = front_preview(root, project, draft, &output.item_id, &output.role)?;
    if card.saved_prompt.lineage_sha256 != output.lineage_hash {
        return Err("The image prompt lineage changed. Read the exact promptTarget again.".into());
    }
    // Only the manual UI may intentionally replace text in the same lineage.
    // MCP replay sees existing verified text and must leave it unchanged.
    let saved = card.saved_prompt.current.is_none();
    if saved {
        draft.manual_color_prompts.record(
            card.target.item_id,
            &card.target.role,
            &output.lineage_hash,
            text,
        )?;
    }
    let result = json!({"projectId":project,"jobId":draft.id,"workflowId":draft.workflow_id,
        "jobRevision":revision(draft,project,b"job"),"workflowRevision":revision(draft,project,b"workflow"),
        "results":[{"itemId":card.target.item_id,"role":card.target.role,
            "lineageHash":output.lineage_hash,"status":if saved {"saved"} else {"already-saved"}}],
        "saved":usize::from(saved),"remaining":0});
    if saved {
        scoped.save(root, project)?;
    } else {
        check_project(root, project)?;
    }
    Ok(result)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Records(BTreeMap<String, Record>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    current: Version,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    history: Vec<Version>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Version {
    lineage_sha256: String,
    text: String,
    saved_at_unix_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct State {
    pub lineage_sha256: String,
    pub current: Option<String>,
    pub stale: bool,
}

impl Records {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn valid(&self) -> bool {
        self.valid_for(false)
    }

    pub(crate) fn valid_depth(&self) -> bool {
        self.valid_for(true)
    }

    fn valid_for(&self, depth: bool) -> bool {
        let version = |v: &Version| {
            v.lineage_sha256.len() == 64
                && v.lineage_sha256
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
                && v.saved_at_unix_ms > 0
                && (if depth {
                    validate_depth(&v.text)
                } else {
                    validate(&v.text)
                }) == Ok(v.text.as_str())
        };
        self.0.len() <= MAX_ITEMS * 4
            && self.0.iter().all(|(key, r)| {
                key.split_once(':').is_some_and(|(id, role)| {
                    Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id && !v.is_nil())
                        && if depth {
                            matches!(role, "depth:front" | "depth:side")
                        } else {
                            matches!(
                                role,
                                "image:front"
                                    | "image:side"
                                    | "foliage:front"
                                    | "foliage:back"
                                    | "foliage:side"
                                    | "foliage:top"
                            )
                        }
                }) && version(&r.current)
                    && r.history.iter().all(version)
            })
    }

    pub(super) fn state(&self, target: &Target, lineage_sha256: String) -> State {
        self.state_for(target.item_id, &target.role, lineage_sha256)
    }

    pub(super) fn state_for(&self, item_id: Uuid, role: &str, lineage_sha256: String) -> State {
        let record = self.0.get(&format!("{item_id}:{role}"));
        let current = record
            .filter(|r| r.current.lineage_sha256 == lineage_sha256)
            .map(|r| r.current.text.clone());
        State {
            stale: current.is_none() && record.is_some(),
            current,
            lineage_sha256,
        }
    }
    /// The caller has already checked the target, full Draft, references and plain text.
    pub(super) fn record(
        &mut self,
        item_id: Uuid,
        role: &str,
        lineage_sha256: &str,
        text: &str,
    ) -> R<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "Cannot timestamp this prompt.")?;
        let saved_at_unix_ms =
            u64::try_from(now.as_millis()).map_err(|_| "Cannot timestamp this prompt.")?;
        let version = Version {
            lineage_sha256: lineage_sha256.into(),
            text: text.into(),
            saved_at_unix_ms,
        };
        match self.0.entry(format!("{item_id}:{role}")) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(Record {
                    current: version,
                    history: vec![],
                });
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                let r = slot.get_mut();
                let previous = std::mem::replace(&mut r.current, version);
                r.history.push(previous);
            }
        }
        Ok(())
    }
}

pub(super) fn validate_depth(raw: &str) -> R<&str> {
    let checked = validate(raw)?;
    let lower = checked.to_lowercase();
    if lower.contains("depth preparation request")
        || lower.contains("checked inputs (paired accepted color")
        || lower.starts_with('#')
    {
        return Err("Save the image description only, not the depth preparation request.".into());
    }
    Ok(checked)
}

pub(crate) fn validate(raw: &str) -> R<&str> {
    let text = raw.trim();
    if text.len() > MAX_BYTES
        || text.encode_utf16().count() < 24
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(
            "Use a plain image prompt with at least 24 characters and at most 20,000 UTF-8 bytes."
                .into(),
        );
    }
    let lower = text.to_lowercase();
    if text.starts_with(['{', '['])
        || text
            .lines()
            .any(|l| l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~"))
        || [
            "color-view preparation request",
            "aetherflow stage request",
            "codex request:",
            "запрос для codex:",
            "\"schemaversion\"",
            "\"requestid\"",
            "mcp__",
            "npm run",
            "node scripts/",
            "call imagegen",
            "open codex and paste",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return Err(
            "Save the image description only, not a JSON, code or preparation request.".into(),
        );
    }
    Ok(text)
}

pub(crate) fn save(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    text: &str,
) -> R<(Draft, Preview)> {
    let text = validate(text)?;
    let mut scoped = request::lock_expected(root, project, expected)?;
    let draft = scoped.draft_mut();
    let mut checked = request::render(root, project, draft, shown.target.clone())?;
    if &checked != shown {
        return Err(
            "This card or its references changed. Reopen it before saving the prompt.".into(),
        );
    }
    if checked.saved_prompt.current.as_deref() != Some(text) {
        let lineage_sha256 = checked.saved_prompt.lineage_sha256.clone();
        draft.manual_color_prompts.record(
            shown.target.item_id,
            &shown.target.role,
            &lineage_sha256,
            text,
        )?;
        checked.saved_prompt = draft
            .manual_color_prompts
            .state(&shown.target, lineage_sha256);
        let saved = draft.clone();
        scoped.save(root, project)?;
        return Ok((saved, checked));
    }
    check_project(root, project)?;
    Ok((draft.clone(), checked))
}

pub(crate) fn for_copy(
    root: &Path,
    project: &str,
    expected: &Draft,
    shown: &Preview,
    editor: &str,
) -> R<String> {
    let typed = validate(editor)?;
    let preview = request::prepare(root, project, expected, shown.target.clone())?;
    if &preview != shown || preview.saved_prompt.current.as_deref() != Some(typed) {
        return Err("Save the current image prompt before copying it. Nothing copied.".into());
    }
    Ok(typed.to_owned())
}
