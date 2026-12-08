//! Review earlier view candidates in the current slot lineage, without
//! giving GPUI a raw path to a file that could change after verification.
use super::*;

impl Route {
    pub(crate) fn view_history(&self, slot: Slot) -> impl Iterator<Item = (usize, &Artifact)> {
        let key = slot.key();
        let floor = self.floors.get(&key).copied().unwrap_or(0);
        let items = self
            .items
            .get(&key)
            .filter(|_| self.completed == 1 && matches!(slot, Slot::View(..)));
        items.into_iter().flat_map(move |versions| {
            versions
                .iter()
                .enumerate()
                .take(versions.len().saturating_sub(1))
                .skip(floor)
                .rev()
        })
    }

    fn checked_view_candidate(&self, slot: Slot, index: usize, sha: &str) -> R<&Artifact> {
        self.view_history(slot)
            .find_map(|(i, a)| (i == index && a.sha256 == sha).then_some(a))
            .ok_or_else(|| "That image version is not in this slot's active history.".into())
    }
}

impl ViewPromptScope {
    pub(crate) fn preview_view_version(
        &self,
        slot: Slot,
        index: usize,
        sha: &str,
    ) -> R<(image::RgbaImage, (File, File))> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let artifact = route.checked_view_candidate(slot, index, sha)?;
        let pixels = checked_pixels(&scope.folder, slot, artifact)?
            .thumbnail(1024, 1024)
            .into_rgba8();
        let guards = scope.lock_for_commit(&route)?;
        self.verify_source_art(&scope)?;
        checked_bytes(&scope.folder, artifact)?;
        Ok((pixels, guards))
    }

    pub(crate) fn restore_view_version(&self, slot: Slot, index: usize, sha: &str) -> R<Route> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let artifact = route.checked_view_candidate(slot, index, sha)?;
        let key = slot.key();
        let version = route.items.get(&key).ok_or("Missing view slot.")?.len();
        if version >= 8 || route.revision == u64::MAX {
            return Err("This view slot reached its revision limit.".into());
        }
        // Keep the same content object; no external source reimport or copying.
        checked_pixels(&scope.folder, slot, artifact)?;
        let mut next = route.clone();
        next.items
            .get_mut(&key)
            .ok_or("Missing view slot.")?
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
        .map_err(|_| "The saved image file is missing or unsafe.")?;
    if artifact.bytes > MAX_IMAGE || file.metadata().map_err(err)?.len() != artifact.bytes {
        return Err("The saved image file size changed.".into());
    }
    let mut bytes = Vec::with_capacity(artifact.bytes as usize);
    file.take(artifact.bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if !artifact.matches(&bytes) {
        return Err("The saved image file checksum changed.".into());
    }
    Ok(bytes)
}

fn checked_pixels(folder: &Path, slot: Slot, artifact: &Artifact) -> R<image::DynamicImage> {
    let bytes = checked_bytes(folder, artifact)?;
    let (extension, pixels) = decode_image(&bytes)?;
    if extension != artifact.extension {
        return Err("The saved image file format does not match its version.".into());
    }
    if matches!(slot, Slot::View(_, _, true)) {
        validate_depth_pixels(&pixels)?;
    }
    Ok(pixels)
}
