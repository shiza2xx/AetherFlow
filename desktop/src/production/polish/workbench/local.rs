//! Explicit local editor handoff for just the saved Character Workbench copy.
use super::*;
pub(crate) use crate::production::local_blender_editor::EditorOpen;
#[cfg(test)]
pub(crate) use crate::production::local_blender_editor::TestEditorRequest;
use crate::{production::local_blender_editor::Editor, projects, viewer_inspect::same_object};
use std::{collections::BTreeSet, ffi::OsString, fs::Metadata};

const MANIFEST_LIMIT: u64 = 8192;
const CHANGED: &str =
    "The Workbench copy changed. Save a fresh copy to open, or submit your edited copy.";
const STORAGE: &str = "Choose a regular Workbench folder outside projects and backups.";
const SCOPE: &str = "The character or Workbench source changed. Reload Texture repair.";

pub(super) fn outside_folder(path: &Path, project: &Path) -> R<PathBuf> {
    crate::production::local_blender_editor::outside_folder(path, project)
}

fn member(dir: &Path, name: &str) -> R<File> {
    projects::open_regular_member(dir, Path::new(name))
        .map_err(|_| "The exact Workbench copy or manifest is missing or unsafe.".into())
}

#[derive(Clone)]
pub(super) struct EditableSeal {
    folder: Metadata,
    manifest: Metadata,
    model: Metadata,
}

impl EditableSeal {
    pub(super) fn inspect(folder: &Path, pin: &Binding) -> R<Self> {
        if projects::directory(folder).ok().as_deref() != Some(folder) {
            return Err(STORAGE.into());
        }
        let dir = fs::symlink_metadata(folder).map_err(|_| STORAGE)?;
        let manifest = member(folder, MANIFEST)?;
        let stamp = manifest.metadata().map_err(|_| CHANGED)?;
        if !(1..=MANIFEST_LIMIT).contains(&stamp.len()) {
            return Err("Invalid Workbench copy manifest size.".into());
        }
        let mut raw = Vec::new();
        projects::stream(manifest, &mut raw, stamp.len()).map_err(|_| CHANGED)?;
        let saved: Binding =
            serde_json::from_slice(&raw).map_err(|_| "Invalid Workbench copy manifest.")?;
        if &saved != pin {
            return Err(
                "This Workbench copy belongs to another project, character or source revision."
                    .into(),
            );
        }
        let model = member(folder, COPY)?.metadata().map_err(|_| CHANGED)?;
        if !(1..=MAX_MODEL).contains(&model.len()) {
            return Err("Workbench BLEND is empty or too large.".into());
        }
        let seal = Self {
            folder: dir,
            manifest: stamp,
            model,
        };
        seal.recheck(folder)?;
        Ok(seal)
    }

    pub(super) fn recheck(&self, folder: &Path) -> R<()> {
        if projects::directory(folder).ok().as_deref() != Some(folder)
            || !same_object(
                &self.folder,
                &fs::symlink_metadata(folder).map_err(|_| CHANGED)?,
            )
        {
            return Err(CHANGED.into());
        }
        for (name, stamp) in [(MANIFEST, &self.manifest), (COPY, &self.model)] {
            if !same_object(
                stamp,
                &member(folder, name)?.metadata().map_err(|_| CHANGED)?,
            ) {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    pub(super) fn snapshot(&self, folder: &Path, mut output: File) -> R<String> {
        let hash = self.checked_stream(folder, &mut output)?;
        output
            .sync_all()
            .map_err(|_| "Cannot sync the private Workbench snapshot.")?;
        self.recheck(folder)?;
        Ok(hash)
    }

    fn checked_stream(&self, folder: &Path, sink: impl Write) -> R<String> {
        self.recheck(folder)?;
        let file = member(folder, COPY)?;
        if !same_object(&self.model, &file.metadata().map_err(|_| CHANGED)?) {
            return Err(CHANGED.into());
        }
        let digest = projects::stream(file, sink, self.model.len())
            .map_err(|_| CHANGED)?
            .1;
        self.recheck(folder)?;
        Ok(digest)
    }
}

fn fresh_members(dir: &Path) -> R<()> {
    let got: BTreeSet<_> = fs::read_dir(dir)
        .map_err(|_| CHANGED)?
        .take(3)
        .map(|e| e.map(|entry| entry.file_name()))
        .collect::<io::Result<_>>()
        .map_err(|_| CHANGED)?;
    if got != BTreeSet::from([OsString::from(MANIFEST), OsString::from(COPY)]) {
        return Err(CHANGED.into());
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct CharacterWorkingCopy {
    root: PathBuf,
    pub(crate) directory: PathBuf,
    pin: Binding,
    seal: EditableSeal,
}

impl CharacterWorkingCopy {
    pub(super) fn capture(
        root: PathBuf,
        directory: &Path,
        pin: Binding,
        source_bytes: u64,
    ) -> R<Self> {
        let directory = outside_folder(directory, &root)?;
        let seal = EditableSeal::inspect(&directory, &pin)?;
        fresh_members(&directory)?;
        if seal.model.len() != source_bytes
            || seal.checked_stream(&directory, io::sink())? != pin.source
        {
            return Err(CHANGED.into());
        }
        Ok(Self {
            root,
            directory,
            pin,
            seal,
        })
    }

    pub(crate) fn current_for(&self, root: &Path, pid: &str, card: &str, revision: u64) -> bool {
        self.root == root
            && self.pin.project == pid
            && self.pin.character == card
            && self.pin.revision == revision
    }

    fn recheck_fresh(&self) -> R<()> {
        if outside_folder(&self.directory, &self.root)? != self.directory {
            return Err(CHANGED.into());
        }
        self.seal.recheck(&self.directory)?;
        fresh_members(&self.directory)?;
        self.seal.recheck(&self.directory)
    }

    pub(crate) fn check_editor(&self, route: &Route) -> R<CheckedEditor> {
        self.recheck_fresh()?;
        let project_inputs = route.pin_local_workbench(&self.root, &self.pin, false)?;
        if self.seal.checked_stream(&self.directory, io::sink())? != self.pin.source {
            return Err(CHANGED.into());
        }
        let editor = Editor::prepare(&self.directory)?;
        CheckedEditor::recheck(self, &project_inputs)?;
        Ok(CheckedEditor {
            copy: self.clone(),
            project_inputs,
            editor,
        })
    }
}

pub(crate) struct CheckedEditor {
    copy: CharacterWorkingCopy,
    project_inputs: projects::DeliveryReads,
    editor: Editor,
}

impl CheckedEditor {
    fn recheck(copy: &CharacterWorkingCopy, project_inputs: &projects::DeliveryReads) -> R<()> {
        project_inputs.recheck(&copy.root).map_err(|_| SCOPE)?;
        copy.recheck_fresh()
    }

    pub(crate) fn launch(self) -> R<EditorOpen> {
        let Self {
            copy,
            project_inputs,
            editor,
        } = self;
        editor.launch(|| Self::recheck(&copy, &project_inputs))
    }

    #[cfg(test)]
    pub(crate) fn test_handoff(self) -> R<TestEditorRequest> {
        let Self {
            copy,
            project_inputs,
            editor,
        } = self;
        editor.test_handoff(|| Self::recheck(&copy, &project_inputs))
    }
}
