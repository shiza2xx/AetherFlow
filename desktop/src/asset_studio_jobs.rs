//! Saved Asset Studio job drafts, separate from manual Prop jobs and finished Assets.
use crate::projects;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, io::Read, path::Path};

pub(crate) const INDEX: &str = "asset-studio-jobs.json";
const LOCK: &str = ".asset-studio-jobs.lock";
const MAX_JOBS: usize = 128;
const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
const JOB: &str = "asset-studio-job-";
const WORKFLOW: &str = "asset-studio-workflow-";
const STAGES: [&str; 5] = ["source", "composition", "images", "geometry", "assembly"];
const CONTRACT: &str = "native_asset_studio_draft_v1";
type R<T> = Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Mode {
    Composite,
    PropSet,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ImageMode {
    #[default]
    Codex,
    Manual,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Create {
    project_id: String,
    name: String,
    mode: Mode,
    #[serde(default)]
    image_generation_mode: ImageMode,
    target: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Draft {
    id: String,
    workflow_id: String,
    name: String,
    mode: Mode,
    image_generation_mode: ImageMode,
    target: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    format: u32,
    drafts: Vec<Draft>,
}

fn valid_suffix(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn valid_id(s: &str) -> bool {
    s.strip_prefix(JOB).is_some_and(valid_suffix)
}

fn valid_text(s: &str, max: usize, multiline: bool) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.chars().count() <= max
        && s.chars()
            .all(|c| !c.is_control() || (multiline && matches!(c, '\t' | '\r' | '\n')))
}

impl Draft {
    fn valid(&self) -> bool {
        valid_id(&self.id)
            && self.workflow_id.strip_prefix(WORKFLOW) == self.id.strip_prefix(JOB)
            && valid_text(&self.name, 240, false)
            && valid_text(&self.target, 4000, true)
    }

    fn detail(&self, project: &str) -> Value {
        json!({
            "contract":CONTRACT,"projectId":project,
            "job":{"id":self.id,"workflowId":self.workflow_id,"name":self.name,"mode":self.mode,
                   "imageGenerationMode":self.image_generation_mode,"target":self.target,
                   "stage":"source","sourceArtifactId":null,"catalogStatus":"idle"},
            "workflow":{"id":self.workflow_id,"assetJobId":self.id,"stages":STAGES,
                        "items":[],"instances":[],"catalogProposal":null},
            "sourceReady":false,"startsGeneration":false
        })
    }
}

impl Book {
    fn load(root: &Path) -> R<Self> {
        if projects::checked(root, Path::new(INDEX))
            .map_err(|_| "Cannot inspect the Asset Studio draft index.")?
            .is_none()
        {
            return Ok(Self {
                format: 1,
                drafts: Vec::new(),
            });
        }
        let mut bytes = Vec::new();
        projects::open_regular_member(root, Path::new(INDEX))
            .map_err(|_| "Cannot open the Asset Studio draft index.")?
            .take(MAX_MANIFEST + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read the Asset Studio draft index.")?;
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err("The Asset Studio draft index exceeds its byte limit.".into());
        }
        let book: Self =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid Asset Studio draft index.")?;
        let mut ids = HashSet::new();
        if book.format != 1
            || book.drafts.len() > MAX_JOBS
            || !book.drafts.iter().all(|r| r.valid() && ids.insert(&r.id))
        {
            return Err("Invalid or duplicate Asset Studio draft records.".into());
        }
        Ok(book)
    }
}

fn check_project(root: &Path, project: &str) -> R<()> {
    let (actual, info) =
        projects::inspect_project(root).map_err(|_| "Cannot verify the active project.")?;
    if actual != root || info.id != project {
        return Err("The active project changed. Reconnect.".into());
    }
    Ok(())
}

pub(crate) fn validate(root: &Path) -> R<()> {
    Book::load(root).map(|_| ())
}

pub(crate) fn create(root: &Path, project: &str, req: Create) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let name = req.name.trim();
    let target = req.target.trim();
    if !valid_text(name, 240, false) || !valid_text(target, 4000, true) {
        return Err(
            "Enter a name (1–240 characters) and a target brief (1–4000 characters).".into(),
        );
    }
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    if book.drafts.len() == MAX_JOBS {
        return Err("Asset Studio draft limit reached for this project.".into());
    }
    let token = tempfile::Builder::new()
        .prefix(JOB)
        .rand_bytes(12)
        .tempfile_in(root)
        .map_err(|_| "Cannot allocate an Asset Studio job ID.")?;
    let id = token
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| valid_id(s) && !book.drafts.iter().any(|d| d.id == *s))
        .ok_or("Cannot allocate a unique Asset Studio job ID.")?;
    let workflow_id = format!("{WORKFLOW}{}", &id[JOB.len()..]);
    let draft = Draft {
        id: id.into(),
        workflow_id,
        name: name.into(),
        mode: req.mode,
        target: target.into(),
        image_generation_mode: req.image_generation_mode,
    };
    let out = draft.detail(project);
    book.drafts.push(draft);
    check_project(root, project)?;
    projects::write_json(root, INDEX, &book, false)
        .map_err(|_| "Cannot save the Asset Studio draft.")?;
    Ok(out)
}

pub(crate) fn get(root: &Path, project: &str, id: &str) -> R<Value> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = book
        .drafts
        .iter()
        .find(|row| row.id == id)
        .ok_or("Asset Studio draft not found in this project.")?;
    check_project(root, project)?;
    Ok(draft.detail(project))
}

pub(crate) fn list(
    root: &Path,
    project: &str,
    mode: Mode,
    query: &str,
    offset: usize,
    limit: usize,
) -> R<Value> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let mut rows = book
        .drafts
        .iter()
        .filter(|d| {
            d.mode == mode
                && (query.is_empty()
                    || d.name.to_lowercase().contains(query)
                    || d.id.to_lowercase().contains(query))
        })
        .skip(offset);
    let jobs: Vec<_> = rows
        .by_ref()
        .take(limit)
        .map(|d| {
            json!({
                "id":d.id,"workflowId":d.workflow_id,"name":d.name,"mode":d.mode,
                "imageGenerationMode":d.image_generation_mode,"stage":"source"
            })
        })
        .collect();
    let next = rows.next().map(|_| offset + jobs.len());
    check_project(root, project)?;
    Ok(json!({
        "contract":CONTRACT,"projectId":project,"mode":mode,"jobs":jobs,
        "pagination":{"offset":offset,"limit":limit,"nextOffset":next}
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_preserves_the_draft_in_an_independent_project() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let original = library.create("Original").unwrap();
        let made = create(
            &original.root,
            &original.info.id,
            Create {
                project_id: original.info.id.clone(),
                mode: Mode::Composite,
                image_generation_mode: ImageMode::Manual,
                name: "Courtyard".into(),
                target: "Keep door and columns separate.".into(),
            },
        )
        .unwrap();
        let id = made["job"]["id"].as_str().unwrap();
        let snapshot = library.backup(&original, None).unwrap();
        let restored = library.restore(&snapshot).unwrap();
        assert_ne!(original.info.id, restored.info.id);
        let reopened = get(&restored.root, &restored.info.id, id).unwrap();
        assert_eq!(reopened["job"], made["job"]);
        assert_eq!(reopened["workflow"], made["workflow"]);
        assert_eq!(reopened["projectId"], restored.info.id);
        assert!(get(&restored.root, &original.info.id, id).is_err());
        assert_eq!(get(&original.root, &original.info.id, id).unwrap(), made);
        assert!(!original.root.join("assets.json").exists());
    }
}
