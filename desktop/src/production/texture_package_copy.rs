//! Copy one already verified Stage 9 group for manual use elsewhere.
//! The managed package, approvals and production route stay unchanged.
use super::{TexturePackageSpec, ViewPromptScope, check_texture_member, verify_texture_directory};
use crate::{
    production::{
        R, Route, digest, groups::texture_binding, local_blender_editor::outside_folder,
        publish_reference_folder_checked, rig::RigMcpScope,
    },
    projects,
    viewer_inspect::same_object,
};
use serde::Serialize;
use std::{
    ffi::OsStr,
    fs::{self, File, Metadata, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const RECEIPT: &str = "handoff.json";
const GROUP_CHANGED: &str =
    "The selected group package or its verified inputs changed. Reopen this stage.";
const DESTINATION: &str = "Choose an ordinary existing folder outside any project or backup.";
const DEST_CHANGED: &str = "The chosen destination folder changed. Choose it again.";
const STAGED_CHANGED: &str = "The staged copy changed. No group folder was saved.";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TextureCopyTarget {
    pub scope: ViewPromptScope,
    pub index: u8,
    pub partition: String,
    pub lineage: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    format: u32,
    kind: &'static str,
    stage: &'static str,
    project_id: String,
    character_id: String,
    workflow_revision: u64,
    group_id: String,
    group_index: u8,
    partition_sha256: String,
    lineage: String,
    files: [Member; 3],
}

#[derive(Serialize)]
struct Member {
    role: &'static str,
    name: String,
    sha256: String,
    bytes: u64,
}

pub(crate) struct VerifiedTextureCopy {
    target: TextureCopyTarget,
    route: Route,
    package: PathBuf,
    inputs: projects::DeliveryReads,
    receipt: Receipt,
}

impl TextureCopyTarget {
    pub(crate) fn source_changed(error: &str) -> bool {
        error == GROUP_CHANGED
    }

    /// A new exact physical proof before the folder chooser opens. No package
    /// generation and no cooperative write leases while the person chooses.
    pub(crate) fn verify(&self) -> R<VerifiedTextureCopy> {
        let name = self.scope.texture_group.as_deref().ok_or(GROUP_CHANGED)?;
        let scope = self.scope.scope().map_err(|_| GROUP_CHANGED)?;
        let (checked, inputs) = projects::capture_project_reads(scope.root, || {
            let route = scope.load().map_err(|_| GROUP_CHANGED)?;
            if route.completed != 8 {
                return Err(GROUP_CHANGED.into());
            }
            let TexturePackageSpec {
                directory,
                lineage,
                members,
                ..
            } = self.scope.texture_package_spec(
                &scope,
                &route,
                self.index,
                name,
                &self.partition,
            )?;
            if lineage != self.lineage {
                return Err(GROUP_CHANGED.into());
            }
            let run = route.group_run().ok_or(GROUP_CHANGED)?;
            // Match the same typed partition receipts and segmented sources
            // as the verified managed texture handoff.
            let rig_scope = RigMcpScope::new(
                scope.root,
                &self.scope.project,
                &self.scope.card,
                self.scope.revision,
            )?;
            texture_binding(&rig_scope, &route, run)?;
            for (_, artifact) in &members {
                check_texture_member(scope.root, &artifact.path(&scope.folder), artifact)?;
            }
            verify_texture_directory(scope.root, &directory, &members).map_err(
                |_| "The exact project package is missing or changed. Prepare or check it again.",
            )?;
            let [model, front, back] = members;
            let files = [
                ("group-model", model),
                ("front-paint", front),
                ("back-paint", back),
            ]
            .map(|(role, (name, artifact))| Member {
                role,
                name,
                bytes: artifact.bytes,
                sha256: artifact.sha256.clone(),
            });
            let receipt = Receipt {
                format: 1,
                kind: "stage9-texture-group-copy",
                stage: "texture-references",
                project_id: self.scope.project.clone(),
                character_id: self.scope.card.clone(),
                workflow_revision: route.revision,
                group_id: name.into(),
                group_index: self.index,
                partition_sha256: self.partition.clone(),
                lineage,
                files,
            };
            Ok((route, directory, receipt))
        })?;
        let (route, package, receipt) = checked;
        Ok(VerifiedTextureCopy {
            target: self.clone(),
            route,
            package,
            inputs,
            receipt,
        })
    }
}

pub(crate) struct TextureCopyDestination {
    project: PathBuf,
    directory: Directory,
}

pub(crate) struct Directory {
    path: PathBuf,
    handle: File,
}

impl Directory {
    pub(crate) fn open(path: PathBuf, hold_parent: bool) -> std::io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = hold_parent;
            options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0220_0000); // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
            if hold_parent {
                options.share_mode(3); // Do not allow deletion/rename of the chosen parent.
            }
        }
        let handle = options.open(&path)?;
        Ok(Self { path, handle })
    }

    pub(crate) fn current(&self, named: &Path) -> std::io::Result<Metadata> {
        let opened = self.handle.metadata()?;
        let live = fs::symlink_metadata(named)?;
        if !opened.is_dir()
            || !live.is_dir()
            || !projects::ordinary(&opened)
            || !projects::ordinary(&live)
            || !same_object(&opened, &live)
        {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        Ok(live)
    }

    pub(crate) fn anchored(&self) -> PathBuf {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            // Only our own held directory descriptor, never a supplied path.
            // Staging and cleanup stay in that directory if its name moves.
            PathBuf::from(format!("/proc/self/fd/{}", self.handle.as_raw_fd()))
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.path.clone()
        }
    }
}

impl TextureCopyDestination {
    /// Pin the returned chooser directory before queuing the copy worker.
    pub(crate) fn choose(project: &Path, selected: &Path) -> R<Self> {
        let path = outside_folder(selected, project).map_err(|_| DESTINATION)?;
        let directory = Directory::open(path, true).map_err(|_| DESTINATION)?;
        let result = Self {
            project: project.into(),
            directory,
        };
        result.recheck(project)?;
        Ok(result)
    }

    fn recheck(&self, project: &Path) -> R<Metadata> {
        let path = &self.directory.path;
        if self.project != project || outside_folder(path, project).ok().as_deref() != Some(path) {
            return Err(DEST_CHANGED.into());
        }
        self.directory
            .current(path)
            .map_err(|_| DEST_CHANGED.into())
    }
}

struct Stage {
    // TempDir must drop before the held descriptors used by its cleanup path.
    temporary: Option<tempfile::TempDir>,
    copy: Directory,
    destination: TextureCopyDestination,
    leaf: String,
}

impl Stage {
    fn start(destination: TextureCopyDestination, group: &str) -> R<Self> {
        Self::start_with_leaf(destination, format!("Texture-{group}-{}", Uuid::new_v4()))
    }

    fn start_with_leaf(destination: TextureCopyDestination, leaf: String) -> R<Self> {
        destination.recheck(&destination.project)?;
        let hidden = format!(".{leaf}");
        let mut builder = tempfile::Builder::new();
        builder.prefix(&hidden).rand_bytes(0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let anchored = destination.directory.anchored();
        let temp = builder
            .tempdir_in(&anchored)
            .map_err(|_| "Cannot stage a group copy in the chosen folder.")?;
        let copy = match Directory::open(temp.path().into(), false) {
            Ok(copy) => copy,
            Err(_) => {
                // Unverified private name: never recursively clean a possible
                // substitute. No staged member has been written yet.
                let _ = temp.keep();
                return Err(STAGED_CHANGED.into());
            }
        };
        let stage = Self {
            temporary: Some(temp),
            copy,
            destination,
            leaf,
        };
        stage.recheck()?;
        Ok(stage)
    }

    fn recheck(&self) -> R<Metadata> {
        let parent = self.destination.recheck(&self.destination.project)?;
        self.copy
            .current(&self.copy.path)
            .map_err(|_| STAGED_CHANGED)?;
        Ok(parent)
    }

    fn publish(mut self) -> R<PathBuf> {
        let parent = self.recheck()?;
        let named = &self.destination.directory.path;
        // Keep publication on the checked named path. The existing publisher
        // checks the opened parent against this stamp and uses no-replace.
        let from = named.join(format!(".{}", self.leaf));
        let to = named.join(&self.leaf);
        self.copy.current(&from).map_err(|_| STAGED_CHANGED)?;
        publish_reference_folder_checked(&from, &to, &parent).map_err(
            |_| "The group copy could not be saved without replacing or using a changed folder.",
        )?;
        let _ = self
            .temporary
            .take()
            .expect("verified private stage")
            .keep();
        let _ = self.destination.directory.handle.sync_all();
        Ok(to)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.temporary.is_some()
            && self.copy.current(&self.copy.path).is_err()
            && let Some(temp) = self.temporary.take()
        {
            // If even the private child was replaced, leave its substitute
            // alone. Moving the parent does not change the anchored path.
            let _ = temp.keep();
        }
    }
}

/// Share the no-replace handoff and guarded cleanup with final delivery.
pub(in crate::production) fn publish_final_copy(
    project: &Path,
    selected: &Path,
    write: impl FnOnce(&Path) -> R<()>,
) -> R<PathBuf> {
    let destination = TextureCopyDestination::choose(project, selected)?;
    let stage = Stage::start_with_leaf(destination, format!("Character-Final-{}", Uuid::new_v4()))
        .map_err(|_| "Cannot stage the final bundle in the chosen folder.")?;
    write(&stage.copy.anchored())?;
    stage.publish().map_err(|_| {
        "The final bundle could not be published without replacing or redirecting it.".into()
    })
}

struct FileSeal {
    name: String,
    metadata: Metadata,
}

fn read_staged(path: &Path) -> R<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path).map_err(|_| STAGED_CHANGED)?;
    let metadata = file.metadata().map_err(|_| STAGED_CHANGED)?;
    if !metadata.is_file() || !projects::ordinary(&metadata) {
        return Err(STAGED_CHANGED.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(STAGED_CHANGED.into());
        }
    }
    Ok(file)
}

fn seal_staged(folder: &Path, name: &str, bytes: u64, sha: &str) -> R<FileSeal> {
    let file = read_staged(&folder.join(name))?;
    let metadata = file.metadata().map_err(|_| STAGED_CHANGED)?;
    if metadata.len() != bytes || projects::stream(file, std::io::sink(), bytes)?.1 != sha {
        return Err(STAGED_CHANGED.into());
    }
    Ok(FileSeal {
        name: name.into(),
        metadata,
    })
}

fn verify_seals(folder: &Path, seals: &[FileSeal]) -> R<()> {
    let mut count = 0;
    for entry in fs::read_dir(folder)
        .map_err(|_| STAGED_CHANGED)?
        .take(seals.len() + 1)
    {
        let name = entry.map_err(|_| STAGED_CHANGED)?.file_name();
        if !seals.iter().any(|f| name == OsStr::new(&f.name)) {
            return Err(STAGED_CHANGED.into());
        }
        count += 1;
    }
    if count != seals.len() {
        return Err(STAGED_CHANGED.into());
    }
    for seal in seals {
        let file = read_staged(&folder.join(&seal.name))?;
        if !same_object(
            &seal.metadata,
            &file.metadata().map_err(|_| STAGED_CHANGED)?,
        ) {
            return Err(STAGED_CHANGED.into());
        }
    }
    Ok(())
}

pub(crate) struct PreparedTextureCopy {
    source: VerifiedTextureCopy,
    stage: Stage,
    seals: Vec<FileSeal>,
    // Keep known writers out only after the potentially long file copy.
    _guards: (File, File),
}

impl VerifiedTextureCopy {
    fn recheck(&self) -> R<()> {
        self.inputs
            .recheck(&self.target.scope.root)
            .map_err(|_| GROUP_CHANGED.into())
    }

    /// Reissue an already verified local handoff into a separate, fixed
    /// project-managed delivery root. No caller-controlled destination.
    pub(crate) fn export_managed(mut self) -> R<serde_json::Value> {
        use crate::production::{err, owned_dir, sync_dir};
        use serde_json::json;
        let root = &self.target.scope.root;
        let scope = self.target.scope.scope()?;
        let mut payload = serde_json::to_value(&self.receipt).map_err(err)?;
        payload["kind"] = json!("stage9-texture-group-delivery");
        let receipt = serde_json::to_vec_pretty(&payload).map_err(err)?;
        let sha = digest(&receipt);
        let parent = scope.folder.join("texture-group-deliveries");
        let directory = parent.join(&sha);
        let rel = directory.strip_prefix(root).map_err(err)?;
        let files = &self.receipt.files;
        let verify = |folder: &Path| -> R<()> {
            let relative = folder.strip_prefix(root).map_err(err)?;
            if projects::directory(folder)? != folder
                || fs::read_dir(folder).map_err(err)?.take(files.len()+2).count() != files.len()+1
            {
                return Err("The existing texture delivery is not exact. No files were overwritten.".into());
            }
            let read = |name: &str, bytes: u64, expected: &str| -> R<()> {
                let file = projects::open_regular_member(root, &relative.join(name))?;
                if file.metadata().map_err(err)?.len() != bytes || projects::stream(file, std::io::sink(), bytes)?.1 != expected {
                    return Err("The existing texture delivery changed. No files were overwritten.".into());
                }
                Ok(())
            };
            for m in files {
                read(&m.name, m.bytes, &m.sha256)?;
            }
            read(RECEIPT, receipt.len() as u64, &sha)
        };
        let existed = projects::checked(root, rel)?.is_some();
        let guards = scope.lock_for_commit(&self.route).map_err(|_| GROUP_CHANGED)?;
        self.recheck()?;
        if !existed {
            if projects::checked(root, parent.strip_prefix(root).map_err(err)?)?.is_none() {
                owned_dir(&parent, true)?;
                // Creating the managed output directory changes the metadata of
                // the captured Character parent. Renew the proof by verifying
                // the original inputs again under the same catalog/route locks.
                let refreshed = self.target.verify()?;
                if refreshed.route != self.route || refreshed.package != self.package
                    || serde_json::to_vec(&refreshed.receipt).map_err(err)?
                        != serde_json::to_vec(&self.receipt).map_err(err)?
                {
                    return Err(GROUP_CHANGED.into());
                }
                self.inputs = refreshed.inputs;
            }
            owned_dir(&parent, false)?;
            // Hold the directory identity before staging. Creating a temp
            // child updates the parent metadata, so take the publish stamp
            // from the same held directory after that intentional change.
            let held_parent = Directory::open(parent.clone(), true).map_err(err)?;
            held_parent.current(&parent).map_err(err)?;
            let working = tempfile::Builder::new().prefix(".texture-delivery-").tempdir_in(&parent).map_err(err)?;
            let parent_stamp = held_parent.current(&parent).map_err(err)?;
            let output = |name: &str| -> R<File> {
                OpenOptions::new().create_new(true).write(true).open(working.path().join(name)).map_err(err)
            };
            for m in files {
                let source = self.package.strip_prefix(root).map_err(err)?.join(&m.name);
                let input = projects::open_regular_member(root, &source)?;
                if input.metadata().map_err(err)?.len() != m.bytes {
                    return Err(GROUP_CHANGED.into());
                }
                let mut out = output(&m.name)?;
                let (actual, digest) = projects::stream(input, &mut out, m.bytes)?;
                if actual != m.bytes || digest != m.sha256 {
                    return Err(GROUP_CHANGED.into());
                }
                out.sync_all().map_err(err)?;
            }
            let mut manifest = output(RECEIPT)?;
            manifest.write_all(&receipt).and_then(|()| manifest.sync_all()).map_err(err)?;
            drop(manifest);
            verify(working.path())?;
            sync_dir(working.path());
            self.recheck()?;
            publish_reference_folder_checked(working.path(), &directory, &parent_stamp)
                .map_err(|_| "Cannot publish into the unchanged managed texture delivery folder without replacement.")?;
            sync_dir(&parent);
        }
        verify(&directory)?;
        self.recheck()?;
        drop(guards);
        let path = rel.to_str().ok_or("Invalid texture delivery path.")?.replace(std::path::MAIN_SEPARATOR, "/");
        Ok(json!({"projectId":self.receipt.project_id,"characterId":self.receipt.character_id,
            "workflowRevision":self.receipt.workflow_revision,"group":self.receipt.group_id,
            "partitionSha256":self.receipt.partition_sha256,"sourcePackageLineage":self.receipt.lineage,
            "receiptSha256":sha,"packageDirectory":path,"files":files,
            "status":if existed {"already-intact"} else {"materialized-exact"},
            "stageAdvanced":false,"startsBlender":false,"uploaded":false}))
    }

    pub(crate) fn stage(self, destination: TextureCopyDestination) -> R<PreparedTextureCopy> {
        let root = &self.target.scope.root;
        destination.recheck(root)?;
        self.recheck()?;
        let stage = Stage::start(destination, &self.receipt.group_id)?;
        let scratch = stage.copy.anchored();
        let mut seals = Vec::with_capacity(4);
        let output = |name: &str| {
            stage.recheck()?;
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(scratch.join(name))
                .map_err(|_| "Cannot write the private group copy.".to_owned())
        };
        for member in &self.receipt.files {
            let relative = self.package.join(&member.name);
            let relative = relative.strip_prefix(root).map_err(|_| GROUP_CHANGED)?;
            let from = projects::open_regular_member(root, relative).map_err(|_| GROUP_CHANGED)?;
            let mut to = output(&member.name)?;
            if projects::stream(from, &mut to, member.bytes)?.1 != member.sha256 {
                return Err(GROUP_CHANGED.into());
            }
            to.sync_all().map_err(|_| STAGED_CHANGED)?;
            drop(to);
            seals.push(seal_staged(
                &scratch,
                &member.name,
                member.bytes,
                &member.sha256,
            )?);
        }
        let raw = serde_json::to_vec_pretty(&self.receipt).map_err(|_| STAGED_CHANGED)?;
        let mut to = output(RECEIPT)?;
        to.write_all(&raw)
            .and_then(|()| to.sync_all())
            .map_err(|_| STAGED_CHANGED)?;
        drop(to);
        seals.push(seal_staged(
            &scratch,
            RECEIPT,
            raw.len() as u64,
            &digest(&raw),
        )?);
        verify_seals(&scratch, &seals)?;
        let _ = stage.copy.handle.sync_all();
        let guards = self
            .target
            .scope
            .scope()?
            .lock_for_commit(&self.route)
            .map_err(|_| GROUP_CHANGED)?;
        self.recheck()?;
        stage.recheck()?;
        Ok(PreparedTextureCopy {
            source: self,
            stage,
            seals,
            _guards: guards,
        })
    }
}

#[cfg(test)]
#[path = "texture_package_copy_tests.rs"]
mod tests;

impl PreparedTextureCopy {
    /// Called only after the native chooser ticket still matches in the
    /// foreground. This last admission does bounded file identity checks.
    pub(crate) fn publish(self) -> R<PathBuf> {
        self.source.recheck()?;
        self.stage.recheck()?;
        verify_seals(&self.stage.copy.anchored(), &self.seals)?;
        self.source.recheck()?;
        self.stage.publish()
    }
}
