//! Review earlier color candidates in the current slot lineage, without
//! giving GPUI a raw path to a file that could change after verification.
use super::*;

impl Route {
    pub(crate) fn color_history(&self, slot: Slot) -> impl Iterator<Item = (usize, &Artifact)> {
        let key = slot.key();
        let floor = self.floors.get(&key).copied().unwrap_or(0);
        let items = self
            .items
            .get(&key)
            .filter(|_| self.completed == 1 && matches!(slot, Slot::View(_, _, false)));
        items.into_iter().flat_map(move |versions| {
            versions
                .iter()
                .enumerate()
                .take(versions.len().saturating_sub(1))
                .skip(floor)
                .rev()
        })
    }

    fn checked_color_candidate(&self, slot: Slot, index: usize, sha: &str) -> R<&Artifact> {
        self.color_history(slot)
            .find_map(|(i, a)| (i == index && a.sha256 == sha).then_some(a))
            .ok_or_else(|| "That color version is not in this slot's active history.".into())
    }
}

impl ViewPromptScope {
    pub(crate) fn preview_color_version(
        &self,
        slot: Slot,
        index: usize,
        sha: &str,
    ) -> R<(image::RgbaImage, (File, File))> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let artifact = route.checked_color_candidate(slot, index, sha)?;
        let pixels = checked_pixels(&scope.folder, artifact)?
            .thumbnail(1024, 1024)
            .into_rgba8();
        let guards = scope.lock_for_commit(&route)?;
        self.verify_source_art(&scope)?;
        checked_bytes(&scope.folder, artifact)?;
        Ok((pixels, guards))
    }

    pub(crate) fn restore_color_version(&self, slot: Slot, index: usize, sha: &str) -> R<Route> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let artifact = route.checked_color_candidate(slot, index, sha)?;
        let key = slot.key();
        let version = route.items.get(&key).ok_or("Missing color slot.")?.len();
        if version >= 8 || route.revision == u64::MAX {
            return Err("This color slot reached its revision limit.".into());
        }
        // Keep the same content object; no external source reimport or copying.
        checked_pixels(&scope.folder, artifact)?;
        let mut next = route.clone();
        next.items
            .get_mut(&key)
            .ok_or("Missing color slot.")?
            .push(artifact.clone());
        let _guards = scope.lock_for_commit(&route)?;
        self.verify_source_art(&scope)?;
        // The decode ran before leasing the route. Re-read the exact bytes
        // under the guard before publishing any new variant.
        checked_bytes(&scope.folder, artifact)?;
        next.save(&scope.folder)?;
        Ok(next)
    }
}

fn checked_bytes(folder: &Path, artifact: &Artifact) -> R<Vec<u8>> {
    let path = artifact.path(folder);
    let relative = path.strip_prefix(folder).map_err(err)?;
    let file = crate::projects::open_regular_member(folder, relative)
        .map_err(|_| "The saved color file is missing or unsafe.")?;
    if artifact.bytes > MAX_IMAGE || file.metadata().map_err(err)?.len() != artifact.bytes {
        return Err("The saved color file size changed.".into());
    }
    let mut bytes = Vec::with_capacity(artifact.bytes as usize);
    file.take(artifact.bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if !artifact.matches(&bytes) {
        return Err("The saved color file checksum changed.".into());
    }
    Ok(bytes)
}

fn checked_pixels(folder: &Path, artifact: &Artifact) -> R<image::DynamicImage> {
    let bytes = checked_bytes(folder, artifact)?;
    let (extension, pixels) = decode_image(&bytes)?;
    if extension != artifact.extension {
        return Err("The saved color file format does not match its version.".into());
    }
    Ok(pixels)
}
