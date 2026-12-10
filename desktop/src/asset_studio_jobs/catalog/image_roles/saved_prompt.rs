//! Separate saved external-generator text records for exact manual image slots.
use super::{
    request::{self, Preview, Target},
    *,
};
use std::collections::BTreeMap;

pub(crate) const MAX_BYTES: usize = 20_000;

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
