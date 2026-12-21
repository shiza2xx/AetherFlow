//! Shared project/card binding for MCP returns from explicit local inbox files.
use super::{INDEX, R, Route, valid_digest};
use crate::{characters, projects};
use std::fs::File;
use std::path::{Component, Path, PathBuf};

pub(super) fn plain_basename(name: &str) -> Option<&Path> {
    let path = Path::new(name);
    let mut parts = path.components();
    (name.trim() == name
        && name.chars().count() <= 160
        && !name.chars().any(char::is_control)
        && !name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        && matches!(parts.next(), Some(Component::Normal(_)))
        && parts.next().is_none())
    .then_some(path)
}

pub(super) struct Scope<'a> {
    pub root: &'a Path,
    pub folder: PathBuf,
    relative: PathBuf,
    project: &'a str,
    character: &'a str,
    revision: u64,
    source: &'a [String],
}

impl<'a> Scope<'a> {
    pub fn new(
        root: &'a Path,
        session_id: &'a str,
        project: &str,
        character: &'a str,
        revision: u64,
        source: &'a [String],
    ) -> R<Self> {
        if project != session_id {
            return Err("The requested project does not match this session.".into());
        }
        if !characters::valid_id(character) {
            return Err("Use an exact character card ID.".into());
        }
        if source.is_empty() || source.len() > 40 || !source.iter().all(|sha| valid_digest(sha)) {
            return Err("Supply the saved source SHA-256 list and exact inbox SHA-256.".into());
        }
        let relative = Path::new("characters").join(character);
        Ok(Self {
            root,
            folder: root.join(&relative),
            relative,
            project: session_id,
            character,
            revision,
            source,
        })
    }

    pub fn load(&self) -> R<Route> {
        let route = self.load_snapshot()?;
        if route.revision != self.revision {
            return Err("The production revision changed; read guided_workflow_get again.".into());
        }
        Ok(route)
    }

    pub(super) fn load_snapshot(&self) -> R<Route> {
        let (real, info) = projects::inspect_project(self.root)
            .map_err(|_| "Cannot read the MCP project. Reconnect.")?;
        if real != self.root || info.id != self.project {
            return Err("The MCP project has changed. Reconnect.".into());
        }
        let catalog = projects::open_regular_member(self.root, Path::new(characters::INDEX))
            .and_then(characters::Catalog::from_stream)
            .map_err(|_| "Cannot read the saved character catalog.")?;
        let card = catalog
            .get(self.character)
            .ok_or("Character not found in this project.")?;
        if !card
            .references
            .iter()
            .map(|r| r.digest())
            .eq(self.source.iter().map(String::as_str))
        {
            return Err("The saved source binding changed; read guided_workflow_get again.".into());
        }
        let route = projects::open_regular_member(self.root, &self.relative.join(INDEX))
            .and_then(Route::from_stream)
            .map_err(|_| "Cannot read the saved production route.")?;
        route.check_source(self.source)?;
        Ok(route)
    }

    // Same lock order as image returns. The long decodes run before this.
    pub fn lock_for_commit(&self, route: &Route) -> R<(File, File)> {
        if route.revision != self.revision {
            return Err("The production revision changed; read guided_workflow_get again.".into());
        }
        self.lock_snapshot(route)
    }

    pub(super) fn lock_snapshot(&self, route: &Route) -> R<(File, File)> {
        let catalog = projects::lease(self.root, ".characters.lock")
            .map_err(|_| "Character catalog is busy or its lock is unsafe.")?;
        if &self.load_snapshot()? != route {
            return Err("The production revision changed; read guided_workflow_get again.".into());
        }
        let production = route
            .guard(&self.folder)
            .map_err(|_| "The production route changed, is busy or has unsafe storage.")?;
        Ok((catalog, production))
    }

    pub fn open_inbox(&self, member: &Path) -> R<File> {
        projects::open_regular_member(self.root, member)
            .map_err(|_| "Inbox file is missing or is not a regular project-local copy.".into())
    }
}
