use super::*;

pub(crate) const STORE: &str = "asset-studio-reference-plans";
pub(super) const MAX_VERSIONS: usize = 64;
const BYTE_LIMIT: u64 = 240_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Version {
    pub lineage: String,
    pub digest: String,
}

impl Version {
    fn path(&self, id: &str) -> PathBuf {
        Path::new(STORE)
            .join(id)
            .join(&self.lineage)
            .join(format!("{}.md", self.digest))
    }

    pub(super) fn valid(&self) -> bool {
        valid_digest(&self.lineage) && valid_digest(&self.digest)
    }

    pub(super) fn read(&self, root: &Path, id: &str) -> R<String> {
        let bytes = read_member(root, &self.path(id))
            .map_err(|e| format!("Cannot read the accepted reference plan: {e}"))?;
        if sha(&bytes) != self.digest {
            return Err("The accepted reference plan failed its SHA-256 check.".into());
        }
        let text = String::from_utf8(bytes).map_err(|_| "The accepted plan is not UTF-8.")?;
        validate(&text)?;
        Ok(text)
    }

    pub(super) fn backup(&self, root: &Path, id: &str) -> R<(PathBuf, String)> {
        self.read(root, id)?;
        Ok((self.path(id), self.digest.clone()))
    }
}

fn read_member(root: &Path, rel: &Path) -> R<Vec<u8>> {
    let file = projects::open_regular_member(root, rel)?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 || len > BYTE_LIMIT {
        return Err("The reference plan must contain UTF-8 Markdown under 240,000 bytes.".into());
    }
    let mut bytes = Vec::new();
    projects::stream(file, &mut bytes, len)?;
    Ok(bytes)
}

pub(super) fn read_return(root: &Path, id: &str, input: &Inputs) -> R<(Version, Vec<u8>)> {
    let path = input.folder(id).join(OUTPUT);
    let bytes = read_member(root, &path)
        .map_err(|e| format!("Cannot read plan.md from the current input folder: {e}"))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "plan.md is not valid UTF-8.")?;
    validate(text)?;
    Ok((
        Version {
            digest: sha(&bytes),
            lineage: input.lineage.clone(),
        },
        bytes,
    ))
}

/// Persist a checked snapshot, never a link to the writable return file.
pub(super) fn put(
    root: &Path,
    id: &str,
    version: &Version,
    bytes: &[u8],
    commit: impl FnOnce() -> R<()>,
) -> R<()> {
    let owned = version.path(id);
    let job_dir = Path::new(STORE).join(id);
    let parent = job_dir.join(&version.lineage);
    for dir in [Path::new(STORE), job_dir.as_path(), parent.as_path()] {
        match projects::checked(root, dir)? {
            Some(m) if m.is_dir() => (),
            None => fs::create_dir(root.join(dir))
                .map_err(|_| "Cannot create the accepted-plan folder.")?,
            _ => return Err("Invalid accepted-plan folder.".into()),
        }
    }
    let target = root.join(&owned);
    let mut newly_published = false;
    if projects::checked(root, &owned)?.is_none() {
        let mut file = tempfile::Builder::new()
            .prefix(".plan-")
            .tempfile_in(root.join(&parent))
            .map_err(|_| "Cannot stage the accepted reference plan.")?;
        file.write_all(bytes)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| "Cannot write the accepted reference plan.")?;
        file.persist_noclobber(&target)
            .map_err(|_| "Cannot publish the accepted reference plan.")?;
        for dir in [
            parent.as_path(),
            job_dir.as_path(),
            Path::new(STORE),
            Path::new(""),
        ] {
            projects::sync_dir(&root.join(dir));
        }
        newly_published = true;
    }
    let result = version.read(root, id).and_then(|_| commit());
    if result.is_err() && newly_published {
        let _ = fs::remove_file(target);
        projects::sync_dir(&root.join(parent));
    }
    result
}

fn placeholder(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "todo" | "tbd" | "n/a" | "none"
    ) || s.chars().all(|c| c == '?')
        || (s.starts_with('[') && s.ends_with(']') && !s.contains('\n'))
}

/// The original schema's ten ATX sections; fenced and indented examples do not
/// count as evidence. Store original bytes after validation, not a rewrite.
pub(super) fn validate(text: &str) -> R<()> {
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
    {
        return Err("The reference plan contains an unsupported control character.".into());
    }
    let len = text.replace("\r\n", "\n").trim().encode_utf16().count();
    if !(160..=60_000).contains(&len) {
        return Err("The reference plan must contain 160–60,000 characters.".into());
    }
    let mut sections: Vec<(&str, Vec<&str>)> = vec![];
    let mut fence: Option<(u8, usize)> = None;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let content = raw.trim_start_matches(' ');
        let indent = raw.len() - content.len();
        if indent > 3 || content.starts_with('\t') {
            continue;
        }
        let marker = content.as_bytes().first().copied();
        let run = marker.map_or(0, |m| {
            content.as_bytes().iter().take_while(|b| **b == m).count()
        });
        if let Some((kind, length)) = fence {
            if marker == Some(kind) && run >= length && content[run..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if matches!(marker, Some(b'`' | b'~')) && run >= 3 {
            fence = marker.map(|m| (m, run));
            continue;
        }
        if marker == Some(b'#')
            && (1..=4).contains(&run)
            && content[run..].starts_with(char::is_whitespace)
        {
            sections.push((content[run..].trim(), vec![]));
        } else if let Some((_, lines)) = sections.last_mut() {
            if !matches!(content.trim(), "" | "-" | "*") {
                lines.push(content.trim());
            }
        }
    }
    for (index, required) in SECTIONS.iter().enumerate() {
        let (_, lines) = sections
            .iter()
            .find(|(heading, _)| heading.eq_ignore_ascii_case(required))
            .ok_or_else(|| format!("The reference plan is missing the “{required}” section."))?;
        let body = lines.join("\n");
        if body.encode_utf16().count() < 12
            || placeholder(body.trim_start_matches(['-', '*']).trim())
        {
            return Err(format!("The “{required}” section needs concrete content."));
        }
        let mut concrete_assumption = false;
        for line in lines {
            let Some(bullet) = line.strip_prefix(['-', '*']) else {
                continue;
            };
            let Some((label, value)) = bullet.split_once(':') else {
                continue;
            };
            let label = label.trim().to_lowercase();
            if !matches!(label.as_str(), "assumption" | "допущение" | "предположение")
            {
                continue;
            }
            let value = value.trim();
            if value.encode_utf16().count() < 6 || placeholder(value) {
                return Err("Every hidden-part assumption needs a concrete description.".into());
            }
            concrete_assumption = true;
        }
        if index == 2 && !concrete_assumption {
            return Err(
                "Label and describe a hidden-part assumption with “Assumption:” or “Допущение:”."
                    .into(),
            );
        }
    }
    Ok(())
}
