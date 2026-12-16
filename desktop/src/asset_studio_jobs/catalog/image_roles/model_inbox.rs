//! Common validation for registering either a module or a whole-sheet GLB.
//! Ownership checks stay in the two respective registration paths.
use super::*;

pub(super) fn exact_uuid(value: &str) -> R<Uuid> {
    Uuid::try_parse(value)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == value)
        .ok_or_else(|| "Supply exact canonical UUIDs.".into())
}

pub(super) fn geometry<'a>(
    book: &'a Book,
    project: &str,
    id: &str,
    expected_revision: u64,
) -> R<&'a Draft> {
    let draft = book
        .drafts
        .iter()
        .find(|d| d.id == id)
        .ok_or("Asset Studio draft not found in this project.")?;
    if revision(draft, project, b"workflow") != expected_revision {
        return Err("The workflow changed. Read asset_job_get again.".into());
    }
    if draft.stage != Stage::Geometry {
        return Err("Open Geometry before returning a model.".into());
    }
    Ok(draft)
}

pub(super) fn lock_geometry(
    root: &Path,
    project: &str,
    id: &str,
    revision: u64,
) -> R<(fs::File, Book, Draft)> {
    check_project(root, project)?;
    let lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = geometry(&book, project, id, revision)?.clone();
    Ok((lease, book, draft))
}

pub(super) struct InboxGlb<'a> {
    member: &'a Path,
    pub name: &'a str,
    sha256: &'a str,
}

impl<'a> InboxGlb<'a> {
    pub fn new(path: &'a str, sha256: &'a str) -> R<Self> {
        if !crate::characters::valid_digest(sha256) {
            return Err("Supply the exact GLB SHA-256.".into());
        }
        let member = crate::production::inbox_glb_path(path)?;
        let name = member
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Missing GLB name.")?;
        Ok(Self {
            member,
            name,
            sha256,
        })
    }

    fn open(&self, root: &Path) -> R<fs::File> {
        projects::open_regular_member(root, self.member)
            .map_err(|_| "Choose a regular GLB in this project's production-model-inbox.".into())
    }

    pub fn read(&self, root: &Path) -> R<(fs::Metadata, std::sync::Arc<Vec<u8>>)> {
        let file = self.open(root)?;
        let stamp = file
            .metadata()
            .map_err(|_| "Cannot inspect the inbox GLB.")?;
        let scene = crate::glb::load_sized_verified_stream(
            self.name.into(),
            file,
            stamp.len(),
            self.sha256,
        )
        .map_err(
            |_| "Check the GLB SHA-256, size (384 MiB maximum) and self-contained model data.",
        )?;
        if scene.triangles == 0 {
            return Err("The GLB contains no visible triangle geometry.".into());
        }
        Ok((stamp, scene.bytes))
    }

    pub fn unchanged(&self, root: &Path, stamp: &fs::Metadata) -> R<bool> {
        let after = self
            .open(root)?
            .metadata()
            .map_err(|_| "Cannot recheck the inbox GLB.")?;
        Ok(crate::viewer_inspect::same_object(stamp, &after))
    }
}
