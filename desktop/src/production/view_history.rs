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
        if matches!(slot, Slot::View(_, _, false)) {
            if let Some(note) = route.color_reconstruction_note(slot, index) {
                next.color_reconstruction_notes
                    .entry(key.clone())
                    .or_default()
                    .insert(version, note.to_owned());
            }
        }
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TextureReferenceHistoryRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    group_id: String,
    slot: String,
    version: Option<usize>,
    expected_sha256: Option<String>,
    expected_lineage_hash: Option<String>,
}

pub(crate) fn texture_reference_history_mcp(
    root: &Path, project: &str, req: TextureReferenceHistoryRequest, restore: bool,
) -> R<serde_json::Value> {
    use serde_json::json;
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let slot = slot_for(&req.slot)
        .filter(|slot| matches!(slot, Slot::Texture(_, Face::Front | Face::Back)))
        .ok_or("Use one exact Front or Back texture reference slot.")?;
    let view = ViewPromptScope {
        root: root.to_owned(), project: project.to_owned(), card: req.character_id.clone(),
        revision: req.expected_revision, source: req.expected_source_sha256s,
        texture_group: Some(req.group_id.clone()),
    };
    let scope = view.scope()?;
    if restore {
        let version = req.version.ok_or("Supply the listed exact version.")?;
        let sha = req.expected_sha256.as_deref().filter(|s| valid_digest(s))
            .ok_or("Supply the listed exact reference SHA-256.")?;
        let lineage = req.expected_lineage_hash.as_deref().filter(|s| valid_digest(s))
            .ok_or("Supply the listed exact history lineage.")?;
        let saved = view.restore_view_version(slot, version, sha, Some(lineage))?;
        let (next, artifact) = saved.pending_texture(slot).ok_or("The expected pending texture is missing.")?;
        return Ok(json!({"projectId":project,"characterId":req.character_id,"revision":saved.revision,
            "groupId":req.group_id,"slot":slot.key(),"restoredFromVersion":version,
            "version":next,"imageSha256":artifact.sha256,"status":"pending-review",
            "reviewApproved":false,"stageAdvanced":false}));
    }
    if req.version.is_some() || req.expected_sha256.is_some() || req.expected_lineage_hash.is_some() {
        return Err("History listing does not take restoration arguments.".into());
    }
    let ((rows,lineage,pending),reads) = crate::projects::capture_delivery_reads(root, || {
        let route = scope.load()?;
        let (_,lineage) = view.checked_identity(&scope,&route,slot)?;
        let pending = route.pending_texture(slot).map(|(version,a)| {
            checked_bytes(&scope.folder,a)?;
            Ok::<_,String>(json!({"expectedCurrentVersion":version,"expectedCurrentSha256":a.sha256}))
        }).transpose()?;
        let mut rows = Vec::new();
        for (version,a) in route.view_history(slot) {
            checked_bytes(&scope.folder,a)?;
            rows.push(json!({"version":version,"imageSha256":a.sha256,
                "bytes":a.bytes,"rejected":route.texture_version_rejected(slot,version)}));
        }
        if scope.load()? != route {
            return Err("The texture reference history changed. Read the current revision again.".into());
        }
        Ok((rows,lineage,pending))
    })?;
    reads.recheck(root)?;
    let mut result=json!({"projectId":project,"characterId":req.character_id,"revision":req.expected_revision,
        "groupId":req.group_id,"slot":slot.key(),"lineageHash":lineage,"versions":rows});
    if let Some(pins)=pending {result["pendingRevision"]=pins;}
    Ok(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AppearanceViewHistoryRequest {
    project_id: String,
    character_id: String,
    expected_revision: u64,
    expected_source_sha256s: Vec<String>,
    slot: String,
    version: Option<usize>,
    expected_sha256: Option<String>,
    expected_color_version: Option<usize>,
    expected_color_sha256: Option<String>,
}

pub(super) fn valid_color_reconstruction_note(text:&str)->bool{
    !text.is_empty() && text==text.trim() && text.encode_utf16().count()<=400
        && !text.chars().any(|c|c.is_control() && !matches!(c,'\n'|'\t'))
}
impl Route {
    pub(super) fn validate_color_reconstruction_notes(&self)->R<()>{
        if self.color_reconstruction_notes.len()>8 {return Err("Invalid Color reconstruction history.".into());}
        for (key,versions) in &self.color_reconstruction_notes {
            if !matches!(super::slot_for(key),Some(Slot::View(_,_,false))) || versions.is_empty()
                || versions.len()>8 || versions.iter().any(|(&version,note)|
                    !valid_color_reconstruction_note(note) || self.items.get(key).and_then(|v|v.get(version)).is_none()) {
                return Err("A reconstruction note needs its exact saved Color candidate.".into());
            }
        }
        Ok(())
    }
    pub(crate) fn color_reconstruction_note(&self,slot:Slot,version:usize)->Option<&str>{
        self.color_reconstruction_notes.get(&slot.key())?.get(&version).map(String::as_str)
    }
}
pub(super) fn valid_depth_revision_note(text:&str)->bool{
    !text.is_empty() && text==text.trim() && text.chars().count()<=2000
        && !text.chars().any(|c|c.is_control() && !matches!(c,'\n'|'\t'))
}
impl Route {
    pub(super) fn validate_depth_revision_notes(&self)->R<()> {
        if self.depth_revision_notes.len()>8 {return Err("Invalid Depth correction history.".into());}
        for (key,versions) in &self.depth_revision_notes {
            let Some(slot)=super::slot_for(key).filter(|s|matches!(s,Slot::View(_,_,true))) else {
                return Err("Depth correction note belongs to a non-Depth slot.".into());
            };
            if versions.is_empty() || versions.len()>8 || versions.iter().any(|(&version,note)|
                version==0 || !valid_depth_revision_note(note)
                || self.items.get(key).and_then(|v|v.get(version)).is_none()
                || self.depth_parent(slot,version).is_none()) {
                return Err("Depth correction note needs its exact saved candidate and Color lineage.".into());
            }
        }
        Ok(())
    }
    pub(crate) fn depth_revision_note(&self,slot:Slot,version:usize)->Option<&str>{
        self.depth_revision_notes.get(&slot.key())?.get(&version).map(String::as_str)
    }
}

pub(crate) fn appearance_view_history_mcp(
    root: &Path, project: &str, req: AppearanceViewHistoryRequest, restore: bool,
) -> R<serde_json::Value> {
    use serde_json::json;
    if req.project_id != project { return Err("The requested project does not match this session.".into()); }
    let slot = slot_for(&req.slot).filter(|s| matches!(s, Slot::View(..)))
        .ok_or("Use one exact native Color or Depth slot.")?;
    let view = ViewPromptScope {
        root: root.to_owned(), project: project.to_owned(), card: req.character_id.clone(),
        revision: req.expected_revision, source: req.expected_source_sha256s, texture_group: None,
    };
    let scope = view.scope()?;
    let dependent = match slot {
        Slot::View(part,face,false) => Some(Slot::View(part,face,true)),
        _ => None,
    };
    let color = color_for_depth(slot);
    if restore {
        let version = req.version.ok_or("Supply the exact listed version.")?;
        let sha = req.expected_sha256.as_deref().filter(|s|valid_digest(s)).ok_or("Supply the listed image SHA-256.")?;
        let route = scope.load()?;
        route.check_stage(slot)?;
        if let Some(color) = color {
            let (i,a) = route.current_view(color).ok_or("The exact current paired Color is required.")?;
            if req.expected_color_version != Some(i) || req.expected_color_sha256.as_deref() != Some(a.sha256.as_str()) {
                return Err("Use the exact current paired Color version and SHA-256 from view history.".into());
            }
        } else if req.expected_color_version.is_some() || req.expected_color_sha256.is_some() {
            return Err("A paired Color pin applies only to a Depth history restore.".into());
        }
        let saved = view.restore_view_version(slot,version,sha,None)?;
        let (i,a) = saved.current_view(slot).ok_or("The restored view is missing.")?;
        return Ok(json!({"projectId":project,"characterId":req.character_id,"revision":saved.revision,
            "slot":slot.key(),"restoredFromVersion":version,"version":i,"imageSha256":a.sha256,
            "depthPairStatus":color.map(|_| saved.depth_pair_state(slot,None).code())
                .or_else(|| dependent.map(|d| saved.depth_pair_state(d,None).code())),
            "status":"pending-review","reviewApproved":false,"stageAdvanced":false}));
    }
    if req.version.is_some() || req.expected_sha256.is_some()
        || req.expected_color_version.is_some() || req.expected_color_sha256.is_some()
    { return Err("History listing does not take restoration arguments.".into()); }
    let ((paired,rows,current_depth_revision,current_color_revision),reads) = crate::projects::capture_delivery_reads(root, || {
        let route = scope.load()?;
        route.check_stage(slot)?;
        view.verify_source_art(&scope)?;
        let paired = color.and_then(|c|route.current_view(c).map(|(v,a)|(c,v,a)))
            .map(|(c,v,a)| -> R<serde_json::Value> {
                let stamp=verify_view(&scope.folder,a)?;
                stamp.recheck(&scope.folder)?;
                Ok(json!({"slot":c.key(),"version":v,"sha256":a.sha256}))
            }).transpose()?;
        let mut rows=Vec::new();
        for (version,a) in route.view_history(slot) {
            checked_bytes(&scope.folder,a)?;
            let pairing = color.map(|_| route.depth_pair_state(slot,Some(version)));
            let mut row=json!({"version":version,"imageSha256":a.sha256,"bytes":a.bytes,
                "restorable":pairing.is_none_or(|p|p == DepthPairState::Matched),
                "depthPairStatus":pairing.map(DepthPairState::code)});
            if let Some(note)=route.depth_revision_note(slot,version){row["correctionNote"]=json!(note);}
            if let Some(note)=route.color_reconstruction_note(slot,version){row["reconstructionNote"]=json!(note);}
            rows.push(row);
        }
        let current_depth_revision = if color.is_some() {
            route.current_view(slot).and_then(|(version,a)|
                route.depth_revision_note(slot,version).map(|note|(version,a,note)))
                .map(|(version,a,note)| -> R<serde_json::Value> {
                    checked_bytes(&scope.folder,a)?;
                    Ok(json!({"version":version,"imageSha256":a.sha256,"bytes":a.bytes,
                        "depthPairStatus":route.depth_pair_state(slot,Some(version)).code(),
                        "correctionNote":note}))
                }).transpose()?
        } else { None };
        let current_color_revision = route.current_view(slot).and_then(|(version,a)|
            route.color_reconstruction_note(slot,version).map(|note|(version,a,note)))
            .map(|(version,a,note)| -> R<serde_json::Value> {
                checked_bytes(&scope.folder,a)?;
                Ok(json!({"version":version,"imageSha256":a.sha256,"bytes":a.bytes,
                    "reconstructionNote":note}))
            }).transpose()?;
        if scope.load()? != route { return Err("The active view history changed. Refresh the revision.".into()); }
        Ok((paired,rows,current_depth_revision,current_color_revision))
    })?;
    reads.recheck(root)?;
    let mut result=json!({"projectId":project,"characterId":req.character_id,"revision":req.expected_revision,
        "slot":slot.key(),"currentPairedColor":paired,"versions":rows});
    if let Some(current)=current_depth_revision { result["currentDepthRevision"]=current; }
    if let Some(current)=current_color_revision { result["currentColorRevision"]=current; }
    Ok(result)
}
