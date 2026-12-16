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

/// One deliberate native chooser / drop result. Its two path fields are
/// transient custody only and cannot be serialized into the project index.
pub(super) struct LocalGlb {
    parent: PathBuf,
    home: PathBuf,
    pub(super) name: String,
    pub(super) sha256: String,
    pub(super) bytes: std::sync::Arc<Vec<u8>>,
    stamp: fs::Metadata,
}

impl LocalGlb {
    pub(super) fn read(path: &Path) -> R<Self> {
        let name = path.file_name().and_then(|n| n.to_str()).ok_or("Choose one local GLB file.")?;
        // Validate only the existing managed basename grammar, never read or
        // create an inbox file for a path selected in the native UI.
        crate::production::inbox_glb_path(&format!("production-model-inbox/{name}"))
            .map_err(|_| "Choose one self-contained GLB with a valid filename.")?;
        let parent = path.parent().ok_or("Choose one local GLB file.")?;
        let home = projects::directory(parent).map_err(|_| "Cannot verify the local GLB folder.")?;
        let file = projects::open_regular_member(&home, Path::new(name))
            .map_err(|_| "Choose a regular local GLB file, not a link.")?;
        let stamp = file.metadata().map_err(|_| "Cannot inspect the selected GLB file.")?;
        if !(1..=crate::glb::MAX_FILE).contains(&stamp.len()) {
            return Err("Choose a nonempty GLB no larger than 384 MiB.".into());
        }
        let mut bytes = Vec::new();
        let (_, sha256) = projects::stream(file, &mut bytes, stamp.len())
            .map_err(|_| "The selected GLB could not be read unchanged.")?;
        let scene = crate::glb::parse_staged_bytes(name.into(), bytes)
            .map_err(|_| "Choose a valid self-contained GLB file.")?;
        if scene.triangles == 0 {
            return Err("The selected GLB has no visible triangles.".into());
        }
        let input = Self { parent: parent.to_owned(), home, name: name.into(), sha256, bytes: scene.bytes, stamp };
        if !input.unchanged() {
            return Err("The selected GLB changed while it was being read.".into());
        }
        Ok(input)
    }

    pub(super) fn unchanged(&self) -> bool {
        projects::directory(&self.parent).ok().as_ref() == Some(&self.home)
            && projects::open_regular_member(&self.home, Path::new(&self.name))
                .ok().and_then(|file| file.metadata().ok())
                .is_some_and(|stamp| crate::viewer_inspect::same_object(&self.stamp, &stamp))
    }
}
