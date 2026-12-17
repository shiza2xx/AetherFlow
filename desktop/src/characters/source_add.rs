//! Copy exactly one managed Gallery original to a saved, active Source stage.
use super::*;
use crate::{
    gallery::{self, Gallery},
    production::Route,
    projects,
    viewer_inspect::same_object,
};
use serde_json::{Value, json};
use std::{collections::HashSet, fs::Metadata};

type R<T> = Result<T, String>;
const STALE: &str = "The saved source or workflow changed. Read guided_workflow_get again.";
const CUSTODY: &str = "The exact managed Gallery source changed or could not be verified.";
const TARGET: &str = "The character's reference folder or saved copy changed.";
const ID_LIMIT: u64 = 9_007_199_254_740_991;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct GallerySourceAdd {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    concept_id: String,
    concept_revision: u64,
    image_sha256: String,
}

impl GallerySourceAdd {
    fn validate(&self, session: &str) -> R<()> {
        let mut seen = HashSet::new();
        if self.project_id != session || !projects::valid_id(session) {
            return Err("The requested project does not match this session.".into());
        }
        if !valid_id(&self.id)
            || !gallery::valid_concept_id(&self.concept_id)
            || self.expected_revision > ID_LIMIT
            || !(1..=ID_LIMIT).contains(&self.concept_revision)
            || !valid_digest(&self.image_sha256)
            || self.expected_source_sha256s.len() > 40
            || !self
                .expected_source_sha256s
                .iter()
                .all(|h| valid_digest(h) && seen.insert(h))
        {
            return Err("Supply the exact character, ordered source SHA-256s, current workflow, Gallery concept revision, and one managed image SHA-256.".into());
        }
        Ok(())
    }

    fn card<'a>(&self, catalog: &'a Catalog) -> R<&'a Character> {
        let card = catalog
            .get(&self.id)
            .ok_or("That character does not exist in this project.")?;
        if !card
            .references
            .iter()
            .map(Reference::digest)
            .eq(self.expected_source_sha256s.iter().map(String::as_str))
        {
            return Err(STALE.into());
        }
        Ok(card)
    }

    fn response(&self, added: bool, card: &Character, route: &Route) -> Value {
        json!({
            "projectId": self.project_id, "characterId": self.id,
            "conceptId": self.concept_id, "conceptRevision": self.concept_revision,
            "imageSha256": self.image_sha256, "added": added,
            "sourceSha256s": card.references.iter().map(Reference::digest).collect::<Vec<_>>(),
            "revision": route.revision, "completed": route.completed,
        })
    }
}

pub(crate) fn add_gallery_source(
    root: &Path,
    session: &str,
    request: GallerySourceAdd,
) -> R<Value> {
    attach(root, session, request, || Ok(()))
}

fn attach(
    root: &Path,
    session: &str,
    request: GallerySourceAdd,
    before_commit: impl FnOnce() -> R<()>,
) -> R<Value> {
    request.validate(session)?;
    let (canonical, info) = projects::inspect_project(root)?;
    if canonical != root || info.id != session {
        return Err("The open project changed. Reconnect before adding a source.".into());
    }
    let catalog = check_link_target(root, &request.id)?;
    let owner = request.card(&catalog)?;
    let route = Route::open_character_source(root, &request.id)?;
    if route.revision != request.expected_revision {
        return Err(STALE.into());
    }
    let duplicate = owner
        .references
        .iter()
        .find(|r| r.digest() == request.image_sha256);
    if duplicate.is_none() && owner.references.len() == 40 {
        return Err("Up to 40 references per character are supported.".into());
    }

    // Gallery precedes Catalog; Catalog precedes the production route. Do not
    // hold the two writer leases while the managed original is decoded.
    let gallery_guard = projects::lease(root, gallery::LOCK)
        .map_err(|_| "Gallery is busy or its lock is unsafe. Read reference_list again.")?;
    let ((reference, bytes, preview), reads) = projects::capture_project_reads(root, || {
        let (canonical, info) = projects::inspect_project(root)?;
        if canonical != root || info.id != session {
            return Err("The open project changed. Reconnect before adding a source.".into());
        }
        let gallery = Gallery::open_owned(root)?;
        let concept = gallery
            .get(&request.concept_id)
            .ok_or("No such Gallery concept exists in this project.")?;
        if concept
            .character_id
            .as_deref()
            .is_some_and(|id| id != request.id)
        {
            return Err("This Gallery concept is linked to a different character.".into());
        }
        let source = gallery.verify_concept_image(
            root,
            &request.concept_id,
            request.concept_revision,
            &request.image_sha256,
        )?;
        let bytes = verified_gallery_bytes(root, &source)?;
        let (reference, bytes, preview) = decode_reference(bytes, &source.image.name)?;
        if reference.digest() != request.image_sha256
            || reference.extension != source.image.extension
        {
            return Err(CUSTODY.into());
        }
        Ok((reference, bytes, preview_png(&preview)?))
    })?;
    let _gallery = gallery_guard;
    let _catalog = projects::lease(root, ".characters.lock")
        .map_err(|_| "The Character catalog is busy or its lock is unsafe.")?;
    let (mut live, catalog_reads) =
        projects::capture_project_reads(root, || check_link_target(root, &request.id))?;
    if request.card(&live)? != owner {
        return Err(STALE.into());
    }
    let _route = route.guard(&owner.path(root))?;
    // Pin the pre-append manifest and the optional route bytes separately:
    // creating the first references folder can change the owner directory.
    let route_relative = Path::new("characters")
        .join(&request.id)
        .join(crate::production::INDEX);
    let route_stamp = optional_file_stamp(root, &route_relative)?;
    let recheck = || -> R<()> {
        reads.recheck(root).map_err(|_| CUSTODY)?;
        catalog_reads.recheck(root).map_err(|_| STALE)?;
        if Route::open_character_source(root, &request.id)? != route
            || !same_optional(&route_stamp, &optional_file_stamp(root, &route_relative)?)
        {
            return Err(STALE.into());
        }
        Ok(())
    };
    recheck()?;
    // Do not return the successful duplicate result for an older pre-append
    // roster. The ordered compare-and-swap above always comes first.
    if let Some(old) = duplicate {
        let path = old.source(&owner.path(root));
        let rel = path.strip_prefix(root).map_err(|_| TARGET)?;
        let stamp = verify_member(root, rel, &request.image_sha256, bytes.len() as u64)?;
        before_commit()?;
        recheck()?;
        if !same_object(&stamp, &optional_file_stamp(root, rel)?.ok_or(TARGET)?) {
            return Err(TARGET.into());
        }
        return Ok(request.response(false, owner, &route));
    }

    let owner_path = owner.path(root);
    let mut output = ReferenceFolder::open(owner_path)?;
    let mut pair = [
        PendingMember::stage(root, &output, reference.source(&output.owner.named), &bytes)?,
        PendingMember::stage(
            root,
            &output,
            reference.thumb(&output.owner.named),
            &preview,
        )?,
    ];
    let card = live
        .entries
        .iter_mut()
        .find(|c| c.id == request.id)
        .ok_or(STALE)?;
    card.references.push(reference);
    let result = request.response(true, card, &route);
    before_commit()?;
    recheck()?;
    output.recheck()?;
    for member in &pair {
        member.ready(root)?;
    }
    let mut created = Created::default();
    for member in &mut pair {
        member.publish(&output, &mut created)?;
    }
    let [original, thumbnail] = &pair;
    let sealed = [
        verify_member(root, &original.relative, &original.digest, original.len)?,
        verify_member(root, &thumbnail.relative, &thumbnail.digest, thumbnail.len)?,
    ];
    #[cfg(unix)]
    {
        output.directory.fd.sync_all().map_err(|_| TARGET)?;
        if output.created_directory {
            output.owner.fd.sync_all().map_err(|_| TARGET)?;
        }
    }
    // Nothing but this one Catalog replacement publishes the attachment.
    recheck()?;
    output.recheck()?;
    for (member, stamp) in pair.iter().zip(&sealed) {
        if !same_object(
            stamp,
            &optional_file_stamp(root, &member.relative)?.ok_or(TARGET)?,
        ) {
            return Err(TARGET.into());
        }
    }
    live.write(root)?;
    created.keep = true;
    output.keep = true;
    Ok(result)
}

fn optional_file_stamp(root: &Path, relative: &Path) -> R<Option<Metadata>> {
    if projects::checked(root, relative)?.is_none() {
        return Ok(None);
    }
    projects::open_regular_member(root, relative)?
        .metadata()
        .map(Some)
        .map_err(|_| TARGET.into())
}

fn same_optional(a: &Option<Metadata>, b: &Option<Metadata>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => same_object(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn verify_member(root: &Path, relative: &Path, expected: &str, len: u64) -> R<Metadata> {
    let file = projects::open_regular_member(root, relative).map_err(|_| TARGET)?;
    let stamp = file.metadata().map_err(|_| TARGET)?;
    if stamp.len() != len
        || projects::stream(file, std::io::sink(), len)
            .map_err(|_| TARGET)?
            .1
            != expected
        || !same_object(&stamp, &optional_file_stamp(root, relative)?.ok_or(TARGET)?)
    {
        return Err(TARGET.into());
    }
    Ok(stamp)
}

struct Directory {
    named: PathBuf,
    fd: File,
}

impl Directory {
    fn open(named: PathBuf, open: &Path) -> R<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0220_0000).share_mode(3);
        }
        let fd = options.open(open).map_err(|_| TARGET)?;
        let directory = Self { named, fd };
        directory.current(open)?;
        Ok(directory)
    }

    fn current(&self, named: &Path) -> R<()> {
        let opened = self.fd.metadata().map_err(|_| TARGET)?;
        let current = fs::symlink_metadata(named).map_err(|_| TARGET)?;
        if !opened.is_dir()
            || !current.is_dir()
            || !projects::ordinary(&current)
            || !same_object(&opened, &current)
        {
            return Err(TARGET.into());
        }
        Ok(())
    }

    fn checked(&self) -> R<()> {
        self.current(&self.named)?;
        if self.named.canonicalize().ok().as_ref() != Some(&self.named) {
            return Err(TARGET.into());
        }
        Ok(())
    }

    fn anchored(&self) -> PathBuf {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            // Staging and rollback stay on our held parent even if it moves.
            PathBuf::from(format!("/proc/self/fd/{}", self.fd.as_raw_fd()))
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.named.clone()
        }
    }
}

struct ReferenceFolder {
    owner: Directory,
    directory: Directory,
    created_directory: bool,
    keep: bool,
}

impl ReferenceFolder {
    fn open(owner_path: PathBuf) -> R<Self> {
        let owner = Directory::open(owner_path.clone(), &owner_path)?;
        owner.checked()?;
        let via_owner = owner.anchored().join("references");
        let created_directory = match fs::create_dir(&via_owner) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(_) => return Err(TARGET.into()),
        };
        let directory = Directory::open(owner.named.join("references"), &via_owner)?;
        let result = Self {
            owner,
            directory,
            created_directory,
            keep: false,
        };
        result.recheck()?;
        Ok(result)
    }

    fn recheck(&self) -> R<()> {
        self.owner.checked()?;
        self.directory.checked()
    }
}

impl Drop for ReferenceFolder {
    fn drop(&mut self) {
        if self.created_directory && !self.keep {
            let anchored = self.owner.anchored().join("references");
            if self.directory.current(&anchored).is_ok() {
                let _ = fs::remove_dir(anchored); // only our still-empty directory
            }
        }
    }
}

struct PendingMember {
    relative: PathBuf,
    leaf: std::ffi::OsString,
    len: u64,
    digest: String,
    before: Option<Metadata>,
    staged: Option<tempfile::NamedTempFile>,
}

impl PendingMember {
    fn stage(root: &Path, folder: &ReferenceFolder, path: PathBuf, bytes: &[u8]) -> R<Self> {
        folder.recheck()?;
        let relative = path.strip_prefix(root).map_err(|_| TARGET)?.to_path_buf();
        let leaf = path.file_name().ok_or(TARGET)?.to_owned();
        let len = bytes.len() as u64;
        let digest = format!("{:x}", Sha256::digest(bytes));
        let before = optional_file_stamp(root, &relative)?;
        let (before, staged) = if before.is_some() {
            (Some(verify_member(root, &relative, &digest, len)?), None)
        } else {
            let mut tmp =
                tempfile::NamedTempFile::new_in(folder.directory.anchored()).map_err(|_| TARGET)?;
            tmp.write_all(bytes)
                .and_then(|()| tmp.as_file().sync_all())
                .map_err(|_| TARGET)?;
            (None, Some(tmp))
        };
        Ok(Self {
            relative,
            leaf,
            len,
            digest,
            before,
            staged,
        })
    }

    fn ready(&self, root: &Path) -> R<()> {
        if !same_optional(&self.before, &optional_file_stamp(root, &self.relative)?) {
            return Err(TARGET.into());
        }
        Ok(())
    }

    fn publish(&mut self, folder: &ReferenceFolder, created: &mut Created) -> R<()> {
        if let Some(staged) = self.staged.take() {
            folder.recheck()?;
            let path = folder.directory.anchored().join(&self.leaf);
            let file = staged.persist_noclobber(&path).map_err(|_| TARGET)?;
            created.members.push((path, file));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Created {
    members: Vec<(PathBuf, File)>,
    keep: bool,
}

impl Drop for Created {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        for (path, file) in self.members.drain(..) {
            if let (Ok(opened), Ok(current)) = (file.metadata(), fs::symlink_metadata(&path))
                && projects::ordinary(&current)
                && same_object(&opened, &current)
            {
                drop(file);
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
#[path = "source_add_tests.rs"]
mod tests;
