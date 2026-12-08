//! Managed texture-only Workbench corrections for the approved returned rig.
use super::*;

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
    proof: Artifact,
    rig: String,
    rig_proof: String,
    parent: String,
    parent_proof: String,
    accepted: bool,
}

#[derive(Eq, PartialEq, Serialize, Deserialize)]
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

    pub(super) fn texture_base(&self) -> Option<(&Artifact, &Artifact)> {
        self.accepted_character_correction()
            .map(|c| (&c.model, &c.preview))
            .or_else(|| self.returned_rig().map(|r| (&r.model, &r.preview)))
    }

    fn workbench_binding(&self, dir: &Path) -> R<Binding> {
        if self.completed != 13 || self.pending_character_correction().is_some() {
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
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        let rig = self.returned_rig().ok_or("Missing approved rig.")?;
        let (model, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        Ok(Binding {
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
        })
    }

    pub(crate) fn prepare_character_correction(
        &self,
        dir: &Path,
        destination: &Path,
    ) -> R<PathBuf> {
        let _lock = self.guard(dir)?;
        let pin = self.workbench_binding(dir)?;
        let (model, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        let target = dir_for_export(destination)?;
        let folder = tempfile::Builder::new()
            .prefix("Character-Workbench-")
            .tempdir_in(&target)
            .map_err(err)?;
        copy_checked(&model.path(dir), &folder.path().join(COPY), model)?;
        write_json(&folder.path().join(MANIFEST), &json!(pin))?;
        sync_dir(folder.path());
        let p = folder.keep();
        sync_dir(&target);
        Ok(p)
    }

    pub(crate) fn submit_character_correction(&self, dir: &Path, picked: &Path) -> R<Self> {
        if self.polish.corrections.versions.len() >= MAX_CANDIDATES {
            return Err("Character Workbench revision history is full.".into());
        }
        let pin = self.workbench_binding(dir)?;
        let folder = picked.canonicalize().map_err(err)?;
        let saved: Binding =
            serde_json::from_value(json_read(&folder.join(MANIFEST), 8192)?).map_err(err)?;
        if pin != saved {
            return Err(
                "This Workbench copy belongs to another project, character or source revision."
                    .into(),
            );
        }
        let rig = self.returned_rig().ok_or("Missing approved rig.")?;
        let (source, _) = self.texture_base().ok_or("Missing Workbench source.")?;
        let scratch = tempfile::Builder::new()
            .prefix("aetherflow-character-correction-")
            .tempdir()
            .map_err(err)?;
        let work = scratch.path().canonicalize().map_err(err)?;
        let snapshot = work.join("snapshot.blend");
        let mut item = marked(&folder.join(COPY))?;
        let mut captured = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&snapshot)
            .map_err(err)?;
        let bytes = io::copy(&mut (&mut item).take(MAX_MODEL + 1), &mut captured).map_err(err)?;
        captured.sync_all().map_err(err)?;
        drop(captured);
        if bytes == 0 || bytes > MAX_MODEL {
            return Err("Workbench BLEND is empty or too large.".into());
        }
        let mut sha = Sha256::new();
        io::copy(&mut marked(&snapshot)?, &mut sha).map_err(err)?;
        let hash = format!("{:x}", sha.finalize());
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
        let mut proof = polish_request(&work, "stage14_texture.py", "workbench-audit", &request)?;
        if proof["outputHash"] != hash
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
        if self.workbench_binding(dir)? != pin {
            return Err("The character or Workbench source changed during the audit.".into());
        }
        let model = store_output(dir, &work, &json!({"path":output,"hash":hash}), "blend")?;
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

    pub(crate) fn review_character_correction(
        &self,
        dir: &Path,
        hash: &str,
        accept: bool,
    ) -> R<Self> {
        let _lock = self.guard(dir)?;
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        let c = self
            .pending_character_correction()
            .filter(|c| c.model.sha256 == hash)
            .ok_or("This Workbench correction is no longer pending.")?;
        let mut next = self.clone();
        if accept {
            verify_correction(dir, c)?;
            let i = self.polish.corrections.pending.unwrap();
            next.polish.corrections.versions[i].accepted = true;
            next.polish.corrections.current = Some(i);
            next.polish.current = None;
            next.polish.scan = None;
        }
        next.polish.corrections.pending = None;
        next.save(dir)?;
        Ok(next)
    }

    pub(super) fn verify_character_correction(&self, dir: &Path) -> R<()> {
        let mut cursor = self.accepted_character_correction();
        let c = &self.polish.corrections;
        let mut before = c.current.unwrap_or(0);
        while let Some(version) = cursor {
            verify_correction(dir, version)?;
            if version.parent == version.rig {
                return Ok(());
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
        Ok(())
    }

    pub(crate) fn preview_character_correction(&self, dir: &Path, hash: &str) -> R<glb::Scene> {
        let _lock = self.guard(dir)?;
        let c = self
            .pending_character_correction()
            .filter(|c| c.model.sha256 == hash)
            .ok_or("This Workbench correction is no longer pending.")?;
        verify_correction(dir, c)?;
        let scene = glb::load_reusing(&c.preview.path(dir), None)?;
        if !c.preview.matches(&scene.bytes) {
            return Err("Saved Workbench preview bytes changed.".into());
        }
        Ok(scene)
    }
}

fn verify_correction(dir: &Path, c: &Correction) -> R<()> {
    for a in c.artifacts() {
        check_artifact(dir, a)?;
    }
    let report = json_read(&c.proof.path(dir), 2 * 1024 * 1024)?;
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
