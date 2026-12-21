//! Managed texture-only Workbench corrections for the approved returned rig.
use super::*;
mod begin;
mod local;
pub(crate) use begin::{
    ManagedEditor, ManagedEditorKey, managed_working_sha, ReauditScopedWorkbenchMcp, reaudit_scoped_workbench,
    BeginCharacterCorrection, SubmitCharacterWorkbench, begin_character_correction,
    submit_character_workbench,
};
pub(crate) use local::{CharacterWorkingCopy, EditorOpen};
#[cfg(test)]
pub(crate) use local::TestEditorRequest;

const MANIFEST: &str = "character-workbench.json";
const COPY: &str = "working.blend";

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Corrections {
    versions: Vec<Correction>,
    pending: Option<usize>,
    current: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Correction {
    pub model: Artifact,
    pub preview: Artifact,
    pub(super) proof: Artifact,
    rig: String,
    rig_proof: String,
    parent: String,
    parent_proof: String,
    accepted: bool,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    format: u8,
    project: String,
    character: String,
    revision: u64,
    rig: String,
    rig_proof: String,
    source: String,
    source_proof: String,
}

/// Identifies one Pending revision even if its preview bytes match an earlier
/// correction. Page state does not confer any authority on this key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CharacterCorrectionReview {
    revision: u64,
    version: usize,
    pub(crate) model_sha256: String,
    preview_sha256: String,
    proof_sha256: String,
}

impl Correction {
    fn artifacts(&self) -> [&Artifact; 3] {
        [&self.model, &self.preview, &self.proof]
    }
}

impl Corrections {
    pub(super) fn empty(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.versions.iter().flat_map(Correction::artifacts)
    }

    pub(super) fn reopen(&mut self, phase: usize) {
        if phase <= 13 {
            self.pending = None;
        }
        if phase < 13 {
            self.current = None;
        }
    }

    fn current(&self) -> Option<&Correction> {
        self.current.and_then(|i| self.versions.get(i))
    }

    pub(super) fn verify_state(&self, route: &Route) -> R<()> {
        let selected = [self.pending, self.current];
        if self.versions.len() > MAX_CANDIDATES
            || self.pending.is_some() && route.completed != 13
            || self.current.is_some() && route.completed < 13
            || self.pending.is_some() && self.pending == self.current
        {
            return Err("Invalid character Workbench review state.".into());
        }
        for (i, c) in self.versions.iter().enumerate() {
            if !artifact_shape(&c.model, "blend")
                || !artifact_shape(&c.proof, "json")
                || !c.preview.valid(Slot::Return(0))
                || ![&c.rig, &c.rig_proof, &c.parent, &c.parent_proof]
                    .into_iter()
                    .all(|x| valid_digest(x))
                || c.model.sha256 == c.parent
                || c.model.sha256 == c.rig
                || if c.parent == c.rig {
                    c.parent_proof != c.rig_proof
                } else {
                    !self.versions[..i].iter().any(|p| {
                        p.accepted
                            && p.rig == c.rig
                            && p.rig_proof == c.rig_proof
                            && p.model.sha256 == c.parent
                            && p.proof.sha256 == c.parent_proof
                    })
                }
            {
                return Err("Invalid character Workbench correction ancestry.".into());
            }
        }
        for (i, accepted) in selected
            .into_iter()
            .zip([false, true])
            .filter_map(|(i, a)| i.map(|i| (i, a)))
        {
            let c = self
                .versions
                .get(i)
                .ok_or("Missing character Workbench revision.")?;
            if c.accepted != accepted
                || route.returned_rig().is_none_or(|r| {
                    c.rig != r.model.sha256
                        || c.rig_proof != r.proof.sha256
                        || c.preview.triangles != r.preview.triangles
                })
            {
                return Err("Character Workbench correction belongs to another rig audit.".into());
            }
        }
        if let Some(c) = route.pending_character_correction()
            && route
                .texture_base()
                .is_none_or(|(model, _)| model.sha256 != c.parent)
        {
            return Err(
                "Pending Workbench correction is not based on the accepted version.".into(),
            );
        }
        Ok(())
    }
}

impl Route {
    pub(crate) fn accepted_character_correction(&self) -> Option<&Correction> {
        self.polish.corrections.current()
    }

    pub(crate) fn pending_character_correction(&self) -> Option<&Correction> {
        let c = &self.polish.corrections;
        c.pending.and_then(|i| c.versions.get(i))
    }

    pub(in crate::production) fn texture_base(&self) -> Option<(&Artifact, &Artifact)> {
        self.accepted_character_correction()
            .map(|c| (&c.model, &c.preview))
            .or_else(|| self.returned_rig().map(|r| (&r.model, &r.preview)))
    }

    fn correction_binding(&self, dir: &Path, reviewing: bool) -> R<(PathBuf, Binding)> {
        if self.completed != 13 || self.pending_character_correction().is_some() != reviewing {
            return Err(
                "Open Texture repair and finish reviewing the pending Workbench correction first."
                    .into(),
            );
        }
        let root = dir
            .parent()
            .filter(|p| p.file_name().is_some_and(|n| n == "characters"))
            .and_then(Path::parent)
            .ok_or("Missing character project.")?;
        let (root, project) = crate::projects::inspect_project(root)?;
        let card = dir
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| crate::characters::valid_id(n))
            .ok_or("Invalid character owner.")?;
        if root.join("characters").join(card) != dir {
            return Err("Character folder changed.".into());
        }
        let rig = self.returned_rig().ok_or("Missing approved rig.")?;
        let (model, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        let pin = Binding {
            format: 1,
            project: project.id,
            character: card.to_owned(),
            revision: self.revision,
            rig: rig.model.sha256.clone(),
            rig_proof: rig.proof.sha256.clone(),
            source: model.sha256.clone(),
            source_proof: self
                .accepted_character_correction()
                .map_or(&rig.proof, |c| &c.proof)
                .sha256
                .clone(),
        };
        Ok((root, pin))
    }

    fn workbench_binding(&self, dir: &Path) -> R<Binding> {
        let (_, pin) = self.correction_binding(dir, false)?;
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        Ok(pin)
    }

    fn pin_local_workbench(
        &self,
        root: &Path,
        pin: &Binding,
        reviewing: bool,
    ) -> R<crate::projects::DeliveryReads> {
        use crate::production::rig::RigMcpScope;
        let scope = RigMcpScope::new(root, &pin.project, &pin.character, pin.revision)?;
        crate::projects::capture_project_reads(root, || {
            let (_, live) = scope.load()?;
            let dir = root.join("characters").join(&pin.character);
            if live != *self || live.correction_binding(&dir, reviewing)?.1 != *pin {
                return Err("The character or Workbench source changed. Reload Texture repair.".into());
            }
            verified_character_workbench_context(
                root, &pin.project, &pin.character, pin.revision, &pin.source, reviewing,
            )?;
            Ok(())
        }).map(|(_, stamps)| stamps)
    }

    pub(crate) fn prepare_character_correction(
        &self,
        dir: &Path,
        destination: &Path,
    ) -> R<CharacterWorkingCopy> {
        let _lock = self.guard(dir)?;
        let (root, pin) = self.correction_binding(dir, false)?;
        let proof = self.pin_local_workbench(&root, &pin, false)?;
        let (model, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        let target = local::outside_folder(destination, &root)?;
        let folder = tempfile::Builder::new()
            .prefix("Character-Workbench-")
            .tempdir_in(&target)
            .map_err(err)?;
        copy_checked(&model.path(dir), &folder.path().join(COPY), model)?;
        write_json(&folder.path().join(MANIFEST), &json!(pin))?;
        let packet = CharacterWorkingCopy::capture(root.clone(), folder.path(), pin, model.bytes)?;
        proof.recheck(&root).map_err(|_| "The character or Workbench source changed while saving.")?;
        sync_dir(folder.path());
        let _ = folder.keep();
        sync_dir(&target);
        Ok(packet)
    }

    pub(crate) fn submit_character_correction(&self, dir: &Path, picked: &Path) -> R<Self> {
        if self.polish.corrections.versions.len() >= MAX_CANDIDATES {
            return Err("Character Workbench revision history is full.".into());
        }
        let (project_root, pin) = self.correction_binding(dir, false)?;
        let folder = local::outside_folder(picked, &project_root)?;
        let phase = local::EditableSeal::inspect(&folder, &pin)?;
        let authority = self.pin_local_workbench(&project_root, &pin, false)?;
        let rig = self.returned_rig().ok_or("Missing approved rig.")?;
        let (source, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        let scratch = tempfile::Builder::new()
            .prefix("aetherflow-character-correction-")
            .tempdir()
            .map_err(err)?;
        let work = scratch.path().canonicalize().map_err(err)?;
        let snapshot = work.join("snapshot.blend");
        let captured = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&snapshot)
            .map_err(err)?;
        let hash = phase.snapshot(&folder, captured)?;
        if hash == pin.source || hash == pin.rig {
            return Err("Save a texture change in the Workbench copy before submitting it.".into());
        }
        // Only the verified private snapshot may be handed to Blender.
        setup_polish(&work)?;
        let output = work.join("outputs").join("corrected.blend");
        fs::rename(snapshot, &output).map_err(err)?;
        let input = work.join("source.blend");
        copy_checked(&source.path(dir), &input, source)?;
        let preview = work.join("outputs").join("corrected.glb");
        let request = json!({"input":input,"inputHash":pin.source,"output":output,"outputHash":hash,"preview":preview});
        let proof = polish_request(&work, "stage14_texture.py", "workbench-audit", &request)?;
        if proof["outputHash"] != hash
            || proof["sourceHash"] != pin.source
            || proof["choice"] != "workbench"
            || !texture_audit_ok(&proof, rig.triangles, rig.bones)
            || !proof["changedMaps"]
                .as_array()
                .is_some_and(|maps| !maps.is_empty() && maps.len() <= MAX_TARGETS)
        {
            return Err(
                "The saved correction did not pass the texture-only Workbench audit.".into(),
            );
        }
        let (preview_file, scene) = checked_preview(preview, &proof, rig.triangles, rig.bones)?;
        let _lock = self.guard(dir)?;
        authority.recheck(&project_root).map_err(|_| "The character or Workbench source changed during the audit.")?;
        phase.recheck(&folder).map_err(|_| "The editable Workbench copy changed during the audit. Close Blender or finish saving, then submit it again.")?;
        self.publish_character_correction(dir, &work, output, pin, proof, preview_file, scene)
    }

    /// Caller must hold the route guard and have verified the exact source,
    /// output hash, preview and texture audit before calling this function.
    fn publish_character_correction(
        &self,
        dir: &Path,
        work: &Path,
        output: PathBuf,
        pin: Binding,
        mut proof: Value,
        preview_file: Artifact,
        scene: glb::Scene,
    ) -> R<Self> {
        let model = store_output(
            dir,
            work,
            &json!({"path":output,"hash":proof["outputHash"]}),
            "blend",
        )?;
        store_bytes(dir, &preview_file, &scene.bytes)?;
        proof["binding"] = json!(pin);
        let proof = store_json(dir, "character-workbench-audit.json", &proof)?;
        let mut next = self.clone();
        let c = &mut next.polish.corrections;
        c.pending = Some(c.versions.len());
        c.versions.push(Correction {
            model,
            preview: preview_file,
            proof,
            rig: pin.rig,
            rig_proof: pin.rig_proof,
            parent: pin.source,
            parent_proof: pin.source_proof,
            accepted: false,
        });
        next.save(dir)?;
        Ok(next)
    }

    #[cfg(test)]
    pub(crate) fn review_character_correction(
        &self,
        dir: &Path,
        hash: &str,
        accept: bool,
    ) -> R<Self> {
        let review = self.character_correction_review()
            .filter(|r| r.model_sha256 == hash)
            .ok_or("This Workbench correction is no longer pending.")?;
        self.decide_character_correction(dir, &review, accept)
    }

    pub(crate) fn character_correction_review(&self) -> Option<CharacterCorrectionReview> {
        let index = self.polish.corrections.pending?;
        let row = self.pending_character_correction()?;
        Some(CharacterCorrectionReview {
            revision: self.revision,
            version: index,
            model_sha256: row.model.sha256.clone(),
            preview_sha256: row.preview.sha256.clone(),
            proof_sha256: row.proof.sha256.clone(),
        })
    }

    fn expected_correction(&self, key: &CharacterCorrectionReview) -> R<&Correction> {
        if self.character_correction_review().as_ref() != Some(key) {
            return Err("This Workbench correction is no longer pending.".into());
        }
        self.pending_character_correction()
            .ok_or_else(|| "This Workbench correction is no longer pending.".into())
    }

    pub(crate) fn decide_character_correction(
        &self,
        dir: &Path,
        key: &CharacterCorrectionReview,
        accept: bool,
    ) -> R<Self> {
        self.expected_correction(key)?;
        let _lock = self.guard(dir)?;
        let (root, pin) = self.correction_binding(dir, true)?;
        let proof = self.pin_local_workbench(&root, &pin, true)?;
        let mut next = self.clone();
        if accept {
            let i = key.version;
            next.polish.corrections.versions[i].accepted = true;
            next.polish.corrections.current = Some(i);
            next.polish.current = None;
            next.polish.scan = None;
        }
        next.polish.corrections.pending = None;
        proof.recheck(&root).map_err(|_| "The exact Workbench correction changed during review.")?;
        next.save(dir)?;
        Ok(next)
    }

    fn accepted_correction_chain(&self) -> R<Vec<&Correction>> {
        let mut cursor = self.accepted_character_correction();
        let c = &self.polish.corrections;
        let mut before = c.current.unwrap_or(0);
        let mut chain = Vec::new();
        while let Some(version) = cursor {
            chain.push(version);
            if version.parent == version.rig {
                break;
            }
            let (i, parent) = c.versions[..before]
                .iter()
                .enumerate()
                .rfind(|(_, row)| {
                    row.accepted
                        && row.model.sha256 == version.parent
                        && row.proof.sha256 == version.parent_proof
                })
                .ok_or("Missing accepted Workbench parent.")?;
            before = i;
            cursor = Some(parent);
        }
        Ok(chain)
    }

    pub(super) fn verify_character_correction(&self, dir: &Path) -> R<()> {
        for version in self.accepted_correction_chain()? {
            verify_correction(dir, version)?;
        }
        Ok(())
    }

    /// Discovery only. The MCP context independently verifies every returned binding.
    pub(crate) fn character_workbench_source_id(&self) -> Option<&str> {
        (self.completed == 13)
            .then(|| self.texture_base().map(|(a, _)| a.sha256.as_str()))
            .flatten()
    }

    pub(crate) fn preview_character_correction(&self, dir: &Path, key: &CharacterCorrectionReview) -> R<glb::Scene> {
        let candidate = self.expected_correction(key)?;
        let _lock = self.guard(dir)?;
        let (root, pin) = self.correction_binding(dir, true)?;
        let proof = self.pin_local_workbench(&root, &pin, true)?;
        let relative = Path::new("characters").join(&pin.character);
        let file = crate::projects::open_regular_member(&root, &candidate.preview.path(&relative))
            .map_err(|_| "Cannot open the exact Workbench preview.")?;
        let scene = glb::load_sized_verified_stream("Workbench correction".into(), file,
            candidate.preview.bytes, &key.preview_sha256)
            .map_err(|_| "Saved Workbench preview bytes changed or cannot be decoded.")?;
        proof.recheck(&root).map_err(|_| "The exact Workbench correction changed during preview.")?;
        Ok(scene)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct ReauditWorkbenchMcp {
    project_id:String,
    id:String,
    expected_revision:u64,
    step_key:String,
    choice:String,
    expected_texture_model_sha256:String,
    expected_texture_audit_sha256:String,
    expected_preview_sha256:String,
}

impl Route {
    pub(crate) fn saved_workbench_reaudit_pins(&self,dir:&Path)->Option<(&Artifact,&Artifact,&Artifact)> {
        let c=self.saved_workbench_reaudit_candidate(dir)?;
        Some((&c.model,&c.proof,&c.preview))
    }
    fn saved_workbench_reaudit_candidate(&self,dir:&Path)->Option<&Correction> {
        self.ordinary_workbench_chain(dir)?.last().copied()
    }
    fn ordinary_workbench_chain(&self,dir:&Path)->Option<Vec<&Correction>> {
        if self.completed!=13 {return None;}
        let rig=self.returned_rig()?;
        let mut chain=self.accepted_correction_chain().ok()?;
        chain.reverse();
        if let Some(pending)=self.pending_character_correction(){chain.push(pending);}
        if chain.is_empty() || chain.len()>3{return None;}
        let (mut parent,mut proof)=(&rig.model,&rig.proof);
        for c in &chain {
            if c.parent!=parent.sha256 || c.parent_proof!=proof.sha256
                || c.rig!=rig.model.sha256 || c.rig_proof!=rig.proof.sha256 || c.proof.bytes>2*1024*1024 {
                return None;
            }
            let f=marked(&c.proof.path(dir)).ok()?;
            if f.metadata().ok()?.len()!=c.proof.bytes {return None;}
            let mut bytes=Vec::new();
            if crate::projects::stream(f,&mut bytes,c.proof.bytes).ok()?.1!=c.proof.sha256 {return None;}
            let stored:Value=serde_json::from_slice(&bytes).ok()?;
            if !ordinary_workbench_proof(&stored) || verify_correction_report(&stored,c).is_err(){return None;}
            (parent,proof)=(&c.model,&c.proof);
        }
        Some(chain)
    }
}

fn ordinary_workbench_proof(stored:&Value)->bool {
    stored["mode"]=="workbench-audit" && stored["choice"]=="workbench"
        && ["operationId","targetObjects","changedObjects","maskedReturn","protectedObjectsVerified","packedOnlyVerified"]
            .iter().all(|key|stored.get(key).is_none())
}

pub(crate) fn reaudit_saved_workbench_mcp(root:&Path,project:&str,req:ReauditWorkbenchMcp)->R<Value> {
    use crate::production::rig::RigMcpScope;
    if project!=req.project_id || req.step_key!="texture-repair" || req.choice!="reaudit-workbench" {
        return Err("Choose the exact project and saved ordinary Workbench re-audit.".into());
    }
    let scope=RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (refs,route)=scope.load()?;
    let dir=root.join("characters").join(&req.id);
    let chain=route.ordinary_workbench_chain(&dir).ok_or(
        "Choose the current ordinary Workbench repair with up to three exact saved receipts.")?;
    let c=*chain.last().ok_or("Missing saved Workbench correction.")?;
    if c.model.sha256!=req.expected_texture_model_sha256 || c.proof.sha256!=req.expected_texture_audit_sha256
        || c.preview.sha256!=req.expected_preview_sha256 {
        return Err("The exact Workbench model, audit or preview changed.".into());
    }
    route.verify_returned(&dir)?;
    let rig=route.returned_rig().ok_or("Missing exact Workbench source rig.")?;
    let mut stamps=vec![(&rig.preview,scope.verify(&rig.preview,std::io::sink(),"saved rig preview")?),
        (&rig.proof,scope.verify(&rig.proof,std::io::sink(),"saved rig proof")?)];
    let mut source=&rig.model;
    let mut previous_revision=None;
    let mut changed_maps=0;
    for step in &chain {
        let mut body=Vec::new();
        stamps.push((&step.proof,scope.verify(&step.proof,&mut body,"saved Workbench audit")?));
        let stored:Value=serde_json::from_slice(&body).map_err(|_|"Invalid saved Workbench audit.")?;
        verify_correction_report(&stored,step)?;
        let binding:Binding=serde_json::from_value(stored["binding"].clone()).map_err(|_|"Invalid saved Workbench owner.")?;
        if !ordinary_workbench_proof(&stored) || binding.format!=1 || binding.project!=project
            || binding.character!=req.id || binding.revision>=route.revision
            || previous_revision.is_some_and(|revision|binding.revision<=revision) {
            return Err("The saved ordinary Workbench audit does not match this owner and revision.".into());
        }
        previous_revision=Some(binding.revision);
        stamps.push((&step.preview,scope.verify(&step.preview,std::io::sink(),"saved Workbench preview")?));
        let temp=tempfile::Builder::new().prefix("af-workbench-history-reaudit-").tempdir().map_err(err)?;
        let work=temp.path().canonicalize().map_err(err)?;
        setup_polish(&work)?;
        let input=work.join("verified-source.blend");
        let output=work.join("saved-workbench.blend");
        for (artifact,path) in [(source,&input),(&step.model,&output)] {
            let mut file=OpenOptions::new().write(true).create_new(true).open(path).map_err(err)?;
            stamps.push((artifact,scope.verify(artifact,&mut file,"exact Workbench BLEND")?));
            file.sync_all().map_err(err)?;
        }
        let preview=work.join("outputs").join("workbench-reaudit.glb");
        let fresh=polish_request(&work,"stage14_texture.py","workbench-audit",&json!({
            "input":input,"inputHash":source.sha256,"output":output,
            "outputHash":step.model.sha256,"preview":preview,
        })).map_err(|_|"Blender could not independently re-audit a saved ordinary Workbench correction.")?;
        if !ordinary_workbench_proof(&fresh) || !texture_audit_ok(&fresh,rig.triangles,rig.bones)
            || !fresh["changedMaps"].as_array().is_some_and(|maps|!maps.is_empty()&&maps.len()<=MAX_TARGETS)
            || !fresh.as_object().is_some_and(|fields|fields.iter().all(|(key,value)|
                key=="blenderVersion" || stored.get(key)==Some(value))) {
            return Err("Fresh Workbench evidence differs from its saved audit.".into());
        }
        let (_,scene)=checked_preview(preview,&fresh,rig.triangles,rig.bones)?;
        if !step.preview.matches(&scene.bytes) {
            return Err("Fresh Workbench preview does not match the exact registered bytes.".into());
        }
        changed_maps=fresh["changedMaps"].as_array().map_or(0,Vec::len);
        source=&step.model;
    }
    scope.recheck(&refs,&route,&stamps)?;
    Ok(json!({"projectId":project,"id":req.id,"stepKey":"texture-repair","choice":"reaudit-workbench",
        "workflowRevision":route.revision,"modelSha256":c.model.sha256,"auditSha256":c.proof.sha256,
        "previewSha256":c.preview.sha256,"changedMaps":changed_maps,"verifiedAuditSteps":chain.len(),
        "status":if c.accepted{"accepted"}else{"pending-review"},"blenderRan":true,"restPreviewMatches":true,
        "projectFilesChanged":false,"stageAdvanced":false,"approved":c.accepted,"approvalChanged":false,
        "deformationQualityVerified":false}))
}

fn verify_correction(dir: &Path, c: &Correction) -> R<()> {
    for a in c.artifacts() {
        check_artifact(dir, a)?;
    }
    let report = json_read(&c.proof.path(dir), 2 * 1024 * 1024)?;
    verify_correction_report(&report, c)
}

fn verify_correction_report(report: &Value, c: &Correction) -> R<()> {
    if report["outputHash"] != c.model.sha256
        || report["previewHash"] != c.preview.sha256
        || report["sourceHash"] != c.parent
        || report["binding"]["source"] != c.parent
        || report["binding"]["source_proof"] != c.parent_proof
        || report["binding"]["rig"] != c.rig
        || report["binding"]["rig_proof"] != c.rig_proof
        || report["choice"] != "workbench"
    {
        return Err("Saved Workbench audit no longer matches the exact correction.".into());
    }
    Ok(())
}

/// Character/rigged-model context only; this endpoint never creates a correction
/// operation, reads an arbitrary path, runs Blender or records a review decision.
pub(crate) fn character_workbench_context(
    root: &Path,
    project_id: &str,
    character_id: &str,
    revision: u64,
    artifact_id: &str,
) -> R<Value> {
    verified_character_workbench_context(
        root,
        project_id,
        character_id,
        revision,
        artifact_id,
        true,
    )
}

pub(super) fn verified_character_workbench_context(
    root: &Path,
    project_id: &str,
    character_id: &str,
    revision: u64,
    artifact_id: &str,
    include_pending: bool,
) -> R<Value> {
    const MAX_PROOF: u64 = 2 * 1024 * 1024;
    use crate::production::rig::RigMcpScope;

    if !valid_digest(artifact_id) {
        return Err("Use the exact Workbench BLEND artifact SHA-256.".into());
    }
    let scope = RigMcpScope::new(root, project_id, character_id, revision)?;
    let (references, route) = scope.load()?;
    if route.character_workbench_source_id() != Some(artifact_id) {
        return Err(
            "Choose the active rigged-model BLEND in Texture repair; refresh guided_workflow_get."
                .into(),
        );
    }
    let rig = route
        .returned_rig()
        .ok_or("Missing approved returned rig.")?;
    let (model, preview) = route.texture_base().ok_or("Missing Workbench model.")?;
    // The native default is the approved returned rig; an accepted correction
    // replaces that input. A pending model is never used as the source.
    let pending = route
        .pending_character_correction()
        .filter(|_| include_pending);
    let mut stamps = Vec::new();
    for (a, label) in [
        (&rig.model, "restored rig BLEND"),
        (&rig.proof, "returned rig audit"),
        (&rig.preview, "restored rig preview"),
    ] {
        stamps.push((a, scope.verify(a, io::sink(), label)?));
    }
    for version in route
        .accepted_correction_chain()?
        .into_iter()
        .chain(pending)
    {
        let mut raw = Vec::new();
        if version.proof.bytes > MAX_PROOF {
            return Err("Saved Workbench audit is too large.".into());
        }
        let audit = scope.verify(&version.proof, &mut raw, "Workbench correction audit")?;
        let report: Value =
            serde_json::from_slice(&raw).map_err(|_| "Malformed Workbench correction audit.")?;
        verify_correction_report(&report, version)?;
        // A restored backup can have a new project ID, but the reviewed
        // correction must still name the exact character that owns this route.
        if report["binding"]["format"] != 1 || report["binding"]["character"] != character_id {
            return Err("Saved Workbench audit belongs to another character.".into());
        }
        stamps.push((&version.proof, audit));
        for (a, label) in [
            (&version.model, "Workbench correction BLEND"),
            (&version.preview, "Workbench correction preview"),
        ] {
            stamps.push((a, scope.verify(a, io::sink(), label)?));
        }
    }
    // Reuse the returned-rig receipt and restoration proof verification rather
    // than treating an indexed BLEND digest as proof of the original rig.
    crate::production::rig::verify_saved_return(
        root,
        project_id,
        character_id,
        revision,
        &rig.proof.sha256,
    )?;
    scope.recheck(&references, &route, &stamps)?;

    Ok(json!({
        "scope":"characterReturnedRigTextureContext",
        "projectId":project_id,
        "characterId":character_id,
        "workflowRevision":revision,
        "currentStepKey":STEPS[13].0,
        "slot":"rigged-model",
        "sourceId":model.sha256,
        "sourceHash":model.sha256,
        "sourceKind":if model.sha256 == rig.model.sha256 {"approved-returned-rig"} else {"accepted-workbench-correction"},
        "source":{"artifactId":model.sha256,"format":"blend","sizeBytes":model.bytes,
                  "previewSha256":preview.sha256,"byteVerification":"sha256Matched"},
        "returnedRig":{"artifactId":rig.model.sha256,"auditSha256":rig.proof.sha256},
        "candidate":pending.map(|c| json!({"artifactId":c.model.sha256,
            "sourceHash":c.parent,"auditSha256":c.proof.sha256,"previewSha256":c.preview.sha256,
            "status":"pending-review","byteVerification":"sha256Matched"})),
        "canReviewInUi":pending.is_some(),
        "purposes":["textures"],
        "channels":["base-color","normal"],
        "readOnly":true,
        "deformationQualityVerified":false,
    }))
}

#[test]
#[ignore="requires ordinary manual Workbench correction created in reviewed Blender"]
fn exact_saved_ordinary_workbench_reaudit_is_read_only(){
    assert_workbench_history_reaudit("AETHERFLOW_QA_NATIVE_WORKBENCH_PROJECT",1,false);
}

#[test]
#[ignore="requires two genuine ordinary Workbench corrections accepted on a native Character"]
fn exact_accepted_workbench_history_reaudit_is_read_only(){
    assert_workbench_history_reaudit("AETHERFLOW_QA_NATIVE_WORKBENCH_HISTORY_PROJECT",2,true);
}

#[cfg(test)]
fn assert_workbench_history_reaudit(env:&str,steps:usize,accepted:bool){
    use std::{io::Write,process::{Command,Stdio}};
    let root=PathBuf::from(std::env::var_os(env).unwrap());
    let bin=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").unwrap();
    let (_,project)=crate::projects::inspect_project(&root).unwrap();
    let cat=crate::characters::Catalog::open(&root).unwrap();
    let card=cat.selected().or_else(||cat.entries.first()).unwrap();
    let folder=card.path(&root);
    let route=Route::open(&folder).unwrap();
    let (model,audit,preview)=route.saved_workbench_reaudit_pins(&folder).unwrap();
    let args=json!({"projectId":project.id,"id":card.id,"expectedRevision":route.revision,
        "stepKey":"texture-repair","choice":"reaudit-workbench","expectedTextureModelSha256":model.sha256,
        "expectedTextureAuditSha256":audit.sha256,"expectedPreviewSha256":preview.sha256});
    let capture=|| {
        fn walk(root:&Path,dir:&Path,m:&mut std::collections::BTreeMap<PathBuf,String>){
            for f in fs::read_dir(dir).unwrap(){
                let f=f.unwrap().path();
                if f.is_dir(){walk(root,&f,m)}
                else {m.insert(f.strip_prefix(root).unwrap().to_owned(),digest(&fs::read(&f).unwrap()));}
            }
        }
        let mut m=std::collections::BTreeMap::new();
        walk(&root,&root,&mut m);
        m
    };
    let exchange=|calls:Vec<Value>| {
        let mut child=Command::new(&bin).arg("--project-mcp").arg(&root)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut pipe=child.stdin.take().unwrap();
        writeln!(pipe,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        writeln!(pipe,"{}",json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        for (i,params) in calls.into_iter().enumerate(){
            writeln!(pipe,"{}",json!({"jsonrpc":"2.0","id":i+2,"method":"tools/call","params":params})).unwrap();
        }
        drop(pipe);
        let out=child.wait_with_output().unwrap(); assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().lines().skip(1).map(|line|{
            let v:Value=serde_json::from_str(line).unwrap();
            serde_json::from_str::<Value>(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        }).collect::<Vec<_>>()
    };
    let validate=|arguments:Value|json!({"name":"guided_validate","arguments":arguments});
    let mut stale=args.clone();stale["expectedRevision"]=json!(route.revision+1);
    let mut wrong=args.clone();wrong["expectedTextureAuditSha256"]=json!(model.sha256);
    let before=capture();
    let replies=exchange(vec![json!({"name":"guided_workflow_get","arguments":{"id":card.id}}),
        validate(stale),validate(wrong),validate(args.clone())]);
    assert_eq!(replies[0]["data"]["savedWorkbenchReaudit"]["arguments"],args);
    assert_eq!(replies[1]["ok"],false);
    assert_eq!(replies[2]["ok"],false);
    assert_eq!(replies[3]["ok"],true,"{:?}",replies[3]);
    let got=&replies[3]["data"];
    assert_eq!(got["changedMaps"],1);
    assert_eq!(got["restPreviewMatches"],true);
    assert_eq!(got["approved"],accepted);
    assert_eq!(got["approvalChanged"],false);
    assert_eq!(got["verifiedAuditSteps"],steps);
    let chain=route.ordinary_workbench_chain(&folder).unwrap();
    assert_eq!(chain.len(),steps);
    let mut damage=vec![audit,model,preview];
    if accepted {
        let prior=chain[0];
        assert_ne!(prior.model.sha256,route.returned_rig().unwrap().model.sha256);
        assert_eq!(chain[1].parent,prior.model.sha256);
        assert_eq!(chain[1].parent_proof,prior.proof.sha256);
        damage.extend([&prior.model,&prior.proof,&prior.preview]);
    }
    assert_eq!(capture(),before);
    for artifact in damage {
        let path=artifact.path(&folder);
        let actual=fs::read(&path).unwrap();
        let mut corrupt=actual.clone(); corrupt[12]^=1;
        fs::write(&path,corrupt).unwrap();
        let damaged=capture();
        assert_eq!(exchange(vec![validate(args.clone())])[0]["ok"],false);
        assert_eq!(capture(),damaged);
        fs::write(&path,actual).unwrap();
    }
    assert_eq!(capture(),before);
    let mut wrong_mode=json!({"mode":"workbench-scoped-audit","choice":"workbench","operationId":"scoped"});
    assert!(!ordinary_workbench_proof(&wrong_mode));
    wrong_mode["mode"]=json!("workbench-audit");
    assert!(!ordinary_workbench_proof(&wrong_mode));
}
