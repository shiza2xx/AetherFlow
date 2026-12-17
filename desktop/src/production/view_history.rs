//! Review earlier image candidates in the current slot lineage, without
//! giving GPUI a raw path to a file that could change after verification.
use super::staged_return::Scope;
use super::view_pairing::{
    color_for_depth, recheck_view_sources, verified_view_sources, verify_view,
};
use super::*;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct TextureApproval {
    version: usize,
    sha256: String,
    partition: String,
    group: String,
}

impl Route {
    pub(super) fn validate_texture_approvals(&self) -> R<()> {
        // Already completed routes from before per-image review may have
        // no receipts. They still open without synthetic approvals.
        for (key, receipt) in &self.texture_approvals {
            if !slot_for(key).is_some_and(|slot| self.texture_accepted(slot))
                || !valid_digest(&receipt.partition)
            {
                return Err(
                    "Texture approval is not bound to the active image and partition.".into(),
                );
            }
        }
        Ok(())
    }

    pub(crate) fn texture_accepted(&self, slot: Slot) -> bool {
        let Slot::Texture(group_index, Face::Front | Face::Back) = slot else {
            return false;
        };
        let key = slot.key();
        let Some(receipt) = self.texture_approvals.get(&key) else {
            return false;
        };
        self.completed >= 8
            && self
                .items
                .get(&key)
                .is_some_and(|v| receipt.version.checked_add(1) == Some(v.len()))
            && self
                .get(slot)
                .is_some_and(|artifact| artifact.sha256 == receipt.sha256)
            && self.group_run().is_some_and(|run| {
                run.manifest.sha256 == receipt.partition
                    && run
                        .groups
                        .get(group_index as usize)
                        .is_some_and(|g| g.id == receipt.group)
            })
    }

    pub(crate) fn pending_texture(&self, slot: Slot) -> Option<(usize, &Artifact)> {
        self.check_stage(slot).ok()?;
        if !matches!(slot, Slot::Texture(..)) || self.texture_accepted(slot) {
            return None;
        }
        let index = self.items.get(&slot.key())?.len().checked_sub(1)?;
        Some((index, self.get(slot)?))
    }

    pub(super) fn validate_texture_rejections(&self) -> R<()> {
        for (key, records) in &self.texture_rejections {
            if !matches!(
                slot_for(key),
                Some(Slot::Texture(_, Face::Front | Face::Back))
            ) || records.is_empty()
                || records.iter().any(|(&version, sha)| {
                    // Rejecting the eighth entry would leave no legal way to replace it.
                    version >= 7
                        || self
                            .items
                            .get(key)
                            .and_then(|v| v.get(version))
                            .is_none_or(|artifact| artifact.sha256 != *sha)
                })
            {
                return Err(
                    "Saved texture rejection is not bound to a replaceable image version.".into(),
                );
            }
        }
        Ok(())
    }

    pub(crate) fn texture_version_rejected(&self, slot: Slot, version: usize) -> bool {
        matches!(slot, Slot::Texture(..))
            && !self.texture_rejections.is_empty()
            && self
                .texture_rejections
                .get(&slot.key())
                .is_some_and(|v| v.contains_key(&version))
    }

    pub(crate) fn rejected_texture(&self, slot: Slot) -> Option<&Artifact> {
        let key = slot.key();
        let records = self.items.get(&key)?;
        let index = records.len().checked_sub(1)?;
        (index >= self.floors.get(&key).copied().unwrap_or(0)
            && self.texture_version_rejected(slot, index))
        .then(|| &records[index])
    }

    pub(crate) fn rejectable_texture(&self, slot: Slot) -> Option<(usize, &Artifact)> {
        let (index, artifact) = self.pending_texture(slot)?;
        (index < 7).then_some((index, artifact))
    }

    pub(crate) fn view_history(&self, slot: Slot) -> impl Iterator<Item = (usize, &Artifact)> {
        let key = slot.key();
        let floor = self.floors.get(&key).copied().unwrap_or(0);
        let active = match slot {
            Slot::View(..) => self.completed == 1,
            Slot::Texture(index, Face::Front | Face::Back) => {
                self.completed == 8
                    && self
                        .group_run()
                        .is_some_and(|run| run.groups.get(index as usize).is_some())
            }
            _ => false,
        };
        let items = self.items.get(&key).filter(|_| active);
        let include_last = self.rejected_texture(slot).is_some();
        items.into_iter().flat_map(move |versions| {
            versions
                .iter()
                .enumerate()
                .take(versions.len().saturating_sub(usize::from(!include_last)))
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
    pub(crate) fn accept_texture_version(
        &self,
        slot: Slot,
        index: usize,
        sha: &str,
        partition: &str,
    ) -> R<Route> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let group = self
            .texture_group
            .as_ref()
            .ok_or("Open the exact texture group.")?;
        if route
            .group_run()
            .is_none_or(|r| r.manifest.sha256 != partition)
        {
            return Err("The active texture partition changed. Reopen this stage.".into());
        }
        let (current, artifact) = route
            .pending_texture(slot)
            .ok_or("Only the current pending texture reference can be accepted.")?;
        if current != index || artifact.sha256 != sha {
            return Err("The current texture image changed. Reopen this stage.".into());
        }
        let _guards = scope.lock_for_commit(&route)?;
        self.checked_identity(&scope, &route, slot)?;
        checked_pixels(&scope.folder, slot, artifact)?;
        let mut next = route.clone();
        next.texture_approvals.insert(
            slot.key(),
            TextureApproval {
                version: index,
                sha256: sha.into(),
                partition: partition.into(),
                group: group.clone(),
            },
        );
        next.save(&scope.folder)?;
        Ok(next)
    }

    pub(crate) fn reject_texture_version(
        &self,
        slot: Slot,
        index: usize,
        sha: &str,
        partition: &str,
    ) -> R<Route> {
        let scope = self.scope()?;
        let route = scope.load()?;
        if self.texture_group.is_none()
            || route
                .group_run()
                .is_none_or(|r| r.manifest.sha256 != partition)
        {
            return Err("The active texture partition changed. Reopen this stage.".into());
        }
        let (current, artifact) = route.rejectable_texture(slot).ok_or(
            "Only the current texture reference with room for a replacement can be returned.",
        )?;
        if current != index || artifact.sha256 != sha {
            return Err("The current texture image changed. Reopen this stage.".into());
        }
        let _guards = scope.lock_for_commit(&route)?;
        self.checked_identity(&scope, &route, slot)?;
        checked_pixels(&scope.folder, slot, artifact)?;
        let mut next = route.clone();
        next.texture_rejections
            .entry(slot.key())
            .or_default()
            .insert(index, sha.into());
        next.save(&scope.folder)?;
        Ok(next)
    }

    pub(crate) fn texture_history_lineage(&self, slot: Slot) -> R<String> {
        if !matches!(slot, Slot::Texture(..)) || self.texture_group.is_none() {
            return Err("Choose an exact texture history slot.".into());
        }
        let scope = self.scope()?;
        let route = scope.load()?;
        let _guards = scope.lock_for_commit(&route)?;
        if route.view_history(slot).next().is_none() {
            return Err(
                "That texture slot has no earlier versions in the active partition.".into(),
            );
        }
        Ok(self.checked_identity(&scope, &route, slot)?.1)
    }

    fn verify_history_inputs(
        &self,
        scope: &Scope,
        route: &Route,
        slot: Slot,
        expected: Option<&str>,
    ) -> R<Option<crate::projects::DeliveryReads>> {
        if matches!(slot, Slot::Texture(..)) {
            let lineage =
                expected.ok_or("Open the exact texture history before using a variant.")?;
            if self.texture_group.is_none()
                || self.checked_identity(scope, route, slot)?.1 != lineage
            {
                return Err(
                    "This texture history belongs to a different group, face or partition.".into(),
                );
            }
        } else {
            if self.texture_group.is_some() || expected.is_some() {
                return Err("This history belongs to a different stage.".into());
            }
            if color_for_depth(slot).is_some() {
                return verified_view_sources(scope, &self.card, &self.source).map(Some);
            }
            self.verify_source_art(scope)?;
        }
        Ok(None)
    }

    pub(crate) fn preview_view_version(
        &self,
        slot: Slot,
        index: usize,
        sha: &str,
        lineage: Option<&str>,
    ) -> R<(image::RgbaImage, (File, File))> {
        let scope = self.scope()?;
        let route = scope.load()?;
        let artifact = route.checked_view_candidate(slot, index, sha)?;
        let pixels = checked_pixels(&scope.folder, slot, artifact)?
            .thumbnail(1024, 1024)
            .into_rgba8();
        let guards = scope.lock_for_commit(&route)?;
        let source_files = self.verify_history_inputs(&scope, &route, slot, lineage)?;
        checked_bytes(&scope.folder, artifact)?;
        if let Some(seal) = source_files {
            recheck_view_sources(&scope, &seal)?;
        }
        Ok((pixels, guards))
    }

    pub(crate) fn restore_view_version(
        &self,
        slot: Slot,
        index: usize,
        sha: &str,
        lineage: Option<&str>,
    ) -> R<Route> {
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
        next.texture_approvals.remove(&key);
        let _guards = scope.lock_for_commit(&route)?;
        let source_files = self.verify_history_inputs(&scope, &route, slot, lineage)?;
        // The decode ran before leasing the route. Re-read the exact bytes
        // under the guard before publishing any new variant.
        if color_for_depth(slot).is_some() {
            let depth_file = verify_view(&scope.folder, artifact)?;
            let (parent, color_file) = route.restorable_depth_parent(&scope.folder, slot, index)?;
            next.depth_parents
                .entry(key)
                .or_default()
                .insert(version, parent);
            depth_file.recheck(&scope.folder)?;
            color_file
                .recheck(&scope.folder)
                .map_err(|_| super::view_pairing::PARENT_DRIFT)?;
        } else {
            checked_bytes(&scope.folder, artifact)?;
        }
        if let Some(seal) = source_files {
            recheck_view_sources(&scope, &seal)?;
        }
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
