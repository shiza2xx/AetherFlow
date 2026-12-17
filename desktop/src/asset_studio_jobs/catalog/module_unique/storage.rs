//! Stage only the copied originals and model in existing job namespaces.
//! No candidate is discoverable from the Book until both folders verify.
use super::{CopyFile, Path, PathBuf, R, Uuid, fs, image_roles, projects};
use crate::{production::publish_reference_folder, viewer_inspect::same_object};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{Metadata, OpenOptions},
};

const UNSAFE: &str = "Could not verify safe storage for this Module copy.";

fn directory(root: &Path, relative: &Path) -> R<Metadata> {
    let path = root.join(relative);
    let stamp = projects::checked(root, relative)
        .map_err(|_| UNSAFE)?
        .filter(|m| m.is_dir())
        .ok_or(UNSAFE)?;
    if path.canonicalize().ok().as_deref() != Some(&path) {
        return Err(UNSAFE.into());
    }
    Ok(stamp)
}

// Cleanup compares physical ownership, not timestamps changed by the
// application's own rename or a failed write to one of its private files.
fn owned(before: &Metadata, now: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        before.dev() == now.dev() && before.ino() == now.ino()
    }
    #[cfg(not(unix))]
    {
        before
            .created()
            .is_ok_and(|stamp| now.created().ok() == Some(stamp))
    }
}

struct OwnedDirectory {
    stamp: Metadata,
    children: BTreeSet<OsString>,
}

struct Folder {
    root: PathBuf,
    destination: PathBuf,
    temporary: PathBuf,
    published: bool,
    kept: bool,
    members: Vec<(PathBuf, Metadata)>,
    directories: BTreeMap<PathBuf, OwnedDirectory>,
}

impl Folder {
    fn stage(root: &Path, destination: PathBuf, files: &[&CopyFile]) -> R<Self> {
        let parent = destination.parent().ok_or(UNSAFE)?;
        directory(root, parent)?;
        if projects::checked(root, &destination)
            .map_err(|_| UNSAFE)?
            .is_some()
        {
            return Err("The new Module storage identity is already occupied.".into());
        }
        let temp = tempfile::Builder::new()
            .prefix(".asset-studio-unique-")
            .tempdir_in(root.join(parent))
            .map_err(|_| UNSAFE)?;
        let temporary = temp
            .path()
            .strip_prefix(root)
            .map_err(|_| UNSAFE)?
            .to_path_buf();
        let dir = OwnedDirectory {
            stamp: directory(root, &temporary)?,
            children: BTreeSet::new(),
        };
        // Keep the TempDir's own cleanup until our checked ownership is
        // installed; Folder takes over exact-member cleanup after that.
        let _ = temp.keep();
        let mut staged = Self {
            root: root.into(),
            destination,
            temporary,
            published: false,
            kept: false,
            members: Vec::new(),
            directories: [(PathBuf::new(), dir)].into(),
        };
        for file in files {
            let leaf = file
                .to
                .strip_prefix(&staged.destination)
                .map_err(|_| UNSAFE)?;
            let file_name = leaf.file_name().ok_or(UNSAFE)?;
            let up = leaf.parent().ok_or(UNSAFE)?;
            if !up.as_os_str().is_empty()
                && up != Path::new("image-front")
                && up != Path::new("image-side")
            {
                return Err(UNSAFE.into());
            }
            if !staged.directories.contains_key(up) {
                staged.check_owned_directory(Path::new(""))?;
                let rel = staged.temporary.join(up);
                fs::create_dir(root.join(&rel)).map_err(|_| UNSAFE)?;
                let sub = OwnedDirectory {
                    stamp: directory(root, &rel)?,
                    children: BTreeSet::new(),
                };
                staged.directories.insert(up.into(), sub);
                staged
                    .directories
                    .get_mut(Path::new(""))
                    .ok_or(UNSAFE)?
                    .children
                    .insert(up.as_os_str().to_owned());
            }
            if !staged
                .directories
                .get_mut(up)
                .ok_or(UNSAFE)?
                .children
                .insert(file_name.to_owned())
            {
                return Err(UNSAFE.into());
            }
            staged.copy_one(file, &leaf.to_path_buf())?;
            projects::sync_dir(&root.join(staged.temporary.join(up)));
        }
        staged.recheck()?;
        Ok(staged)
    }

    fn relative(&self) -> &Path {
        if self.published {
            &self.destination
        } else {
            &self.temporary
        }
    }

    fn relative_directory(&self, child: &Path) -> PathBuf {
        if child.as_os_str().is_empty() {
            // join("") appends a separator. The checked path resolver
            // deliberately rejects empty path components, including that.
            self.relative().to_path_buf()
        } else {
            self.relative().join(child)
        }
    }

    fn check_owned_directory(&self, rel: &Path) -> R<()> {
        let original = self.directories.get(rel).ok_or(UNSAFE)?;
        let current = directory(&self.root, &self.relative_directory(rel))?;
        if !owned(&original.stamp, &current) {
            return Err(UNSAFE.into());
        }
        Ok(())
    }

    fn copy_one(&mut self, source: &CopyFile, leaf: &Path) -> R<()> {
        let opt = || {
            projects::open_regular_member(&self.root, &source.from)
                .map_err(|_| "An exact source file for this Module could not be opened.")
        };
        let original = opt()?;
        let old = original.metadata().map_err(|_| UNSAFE)?;
        if old.len() != source.bytes {
            return Err("An exact source file for this Module changed.".into());
        }
        self.check_owned_directory(Path::new(""))?;
        self.check_owned_directory(leaf.parent().ok_or(UNSAFE)?)?;
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.root.join(self.relative()).join(leaf))
            .map_err(|_| UNSAFE)?;
        self.members
            .push((leaf.into(), out.metadata().map_err(|_| UNSAFE)?));
        let (_, actual) = projects::stream(original, &mut out, source.bytes)
            .map_err(|_| "An exact source file could not be copied.")?;
        out.sync_all().map_err(|_| UNSAFE)?;
        if actual != source.sha256 || !same_object(&old, &opt()?.metadata().map_err(|_| UNSAFE)?) {
            return Err("An exact source file for this Module changed during copying.".into());
        }
        self.members.last_mut().ok_or(UNSAFE)?.1 = out.metadata().map_err(|_| UNSAFE)?;
        Ok(())
    }

    fn recheck(&self) -> R<()> {
        let home = self.relative();
        for (rel, expected) in &self.directories {
            let dir = self.relative_directory(rel);
            self.check_owned_directory(rel)?;
            let found = fs::read_dir(self.root.join(&dir))
                .map_err(|_| UNSAFE)?
                .take(expected.children.len() + 1)
                .map(|row| row.map(|v| v.file_name()))
                .collect::<std::io::Result<BTreeSet<_>>>()
                .map_err(|_| UNSAFE)?;
            if found != expected.children {
                return Err(UNSAFE.into());
            }
        }
        for (member, seal) in &self.members {
            let current = projects::open_regular_member(&self.root, &home.join(member))
                .and_then(|f| f.metadata().map_err(|_| UNSAFE.into()))
                .map_err(|_| UNSAFE)?;
            if !same_object(seal, &current) {
                return Err(UNSAFE.into());
            }
        }
        Ok(())
    }

    fn publish(&mut self) -> R<()> {
        self.recheck()?;
        let destination = self.root.join(&self.destination);
        let parent = self.destination.parent().ok_or(UNSAFE)?;
        directory(&self.root, parent)?;
        publish_reference_folder(&self.root.join(&self.temporary), &destination)
            .map_err(|_| "Cannot publish the new Module copy without replacing existing files.")?;
        self.published = true;
        projects::sync_dir(&self.root.join(parent));
        self.recheck()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        // A late refusal can remove only the exact files we created. Never
        // recursively remove a substituted folder or an unexpected member.
        if self.check_owned_directory(Path::new("")).is_err() {
            return;
        }
        let path = self.root.join(self.relative());
        for (rel, stamp) in &self.members {
            if rel
                .parent()
                .is_some_and(|dir| self.check_owned_directory(dir).is_ok())
                && projects::open_regular_member(&self.root, &self.relative().join(rel))
                    .ok()
                    .and_then(|file| file.metadata().ok())
                    .is_some_and(|now| owned(stamp, &now))
            {
                let _ = fs::remove_file(path.join(rel));
            }
        }
        for rel in self
            .directories
            .keys()
            .filter(|p| !p.as_os_str().is_empty())
        {
            if self.check_owned_directory(rel).is_ok() {
                let _ = fs::remove_dir(path.join(rel));
            }
        }
        let _ = fs::remove_dir(&path);
        if let Some(parent) = path.parent() {
            projects::sync_dir(parent);
        }
    }
}

pub(super) struct Package {
    colors: Folder,
    model: Folder,
}

impl Package {
    pub(super) fn stage(
        root: &Path,
        job: &str,
        item: Uuid,
        colors: &[CopyFile],
        model: &CopyFile,
    ) -> R<Self> {
        if !(1..=2).contains(&colors.len()) {
            return Err(UNSAFE.into());
        }
        let path = |store: &str| Path::new(store).join(job).join(item.to_string());
        let color_members = colors.iter().collect::<Vec<_>>();
        Ok(Self {
            colors: Folder::stage(root, path(image_roles::candidate::STORE), &color_members)?,
            model: Folder::stage(root, path(image_roles::module_return::STORE), &[model])?,
        })
    }

    pub(super) fn publish(&mut self) -> R<()> {
        self.colors.publish()?;
        self.model.publish()
    }

    pub(super) fn recheck(&self) -> R<()> {
        self.colors.recheck()?;
        self.model.recheck()
    }

    pub(super) fn keep(mut self) {
        self.colors.kept = true;
        self.model.kept = true;
    }
}
