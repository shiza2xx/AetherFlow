//! FBX return bound to one exact local rig handoff. No external service calls.
use super::*;

const VERIFY_RETURN: &str = include_str!("../stage13_verify.py");
const FBX_MAGIC: &[u8] = b"Kaydara FBX Binary  \x00\x1a\x00";
const MAX_BONES: usize = 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReturnedState {
    versions: Vec<ReturnedRig>,
    current: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    submissions: Vec<RigSubmission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submitted: Option<usize>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RigSubmission {
    fbx: Artifact,
    handoff: usize,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReturnedRig {
    pub input: Artifact,
    pub model: Artifact,
    pub proof: Artifact,
    pub preview: Artifact,
    pub bones: usize,
    pub weighted_vertices: usize,
    pub triangles: usize,
    pub max_influences: usize,
    pub actions: usize,
    handoff: usize,
}
impl ReturnedRig {
    fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        [&self.input, &self.model, &self.proof, &self.preview].into_iter()
    }
}

pub(crate) fn verify_saved_return(
    root: &Path,
    project_id: &str,
    character_id: &str,
    expected_revision: u64,
    expected_audit_sha: &str,
) -> R<Value> {
    if !valid_digest(expected_audit_sha) {
        return Err("Use the exact 64-character returned-rig audit SHA-256.".into());
    }
    let scope = RigMcpScope::new(root, project_id, character_id, expected_revision)?;
    let (ref_ids, route) = scope.load()?;
    let returned = route
        .returned_rig()
        .ok_or("No active saved returned rig.")?;
    if returned.proof.sha256 != expected_audit_sha {
        return Err("The requested SHA-256 is not the active returned-rig audit.".into());
    }
    let source = route.rig_source().ok_or("No active saved rig source.")?;
    let receipt = route
        .rig_handoff_receipt()
        .ok_or("No active saved rig handoff.")?;
    let receipt_stamp = scope.receipt(receipt, source)?;
    let mut buffer = Vec::new();
    if returned.proof.bytes > 256 * 1024 {
        return Err("Saved returned-rig audit is too large.".into());
    }
    let audit_stamp = scope.verify(&returned.proof, &mut buffer, "returned-rig audit")?;
    let audit: Value =
        serde_json::from_slice(&buffer).map_err(|_| "Malformed saved returned-rig audit.")?;
    if audit["schemaVersion"] != 1
        || audit["autoexec"] != "disabled"
        || audit["handoffSha256"] != receipt.sha256
        || audit["geometryBaselineSha256"] != source.geometry.sha256
        || audit["surfaceBaselineSha256"] != source.surface.sha256
        || audit["hashes"]
            != json!({"return":returned.input.sha256,
             "baseline":source.baseline.sha256,"restored":returned.model.sha256})
        || audit["previewHash"] != returned.preview.sha256
        || audit["bones"] != returned.bones
        || audit["vertices"] != returned.weighted_vertices
        || audit["triangles"] != returned.triangles
        || audit["maxInfluences"] != returned.max_influences
        || audit["actions"] != returned.actions
        || audit["previewIsRestPose"] != true
        || audit["deformationQualityVerified"] != false
    {
        return Err(
            "Saved audit does not match the active returned rig, its handoff or recorded checks."
                .into(),
        );
    }
    let fbx_stamp = scope.verify(&returned.input, io::sink(), "returned rig FBX")?;
    let model_stamp = scope.verify(&returned.model, io::sink(), "restored rig BLEND")?;
    scope.recheck(
        &ref_ids,
        &route,
        &[
            (receipt, receipt_stamp),
            (&returned.proof, audit_stamp),
            (&returned.input, fbx_stamp),
            (&returned.model, model_stamp),
        ],
    )?;
    Ok(json!({
        "scope":"savedLocalReturnedRig","projectId":project_id,"characterId":character_id,
        "revision":route.revision,"reviewApproved":route.completed > 12,
        "handoffReceipt":verified_rig_file(receipt),"audit":verified_rig_file(&returned.proof),
        "returnedFbx":verified_rig_file(&returned.input),"restoredBlend":verified_rig_file(&returned.model),
        "preview":{"sha256":returned.preview.sha256,"byteVerification":"notChecked",
            "recordedRestPose":true},
        "recorded":{"bones":returned.bones,"weightedVertices":returned.weighted_vertices,
            "triangles":returned.triangles,"maxInfluences":returned.max_influences,"actions":returned.actions},
        "deformationQualityVerified":false,"providerSubmissionVerified":false,"unityImportVerified":false,
    }))
}

pub(crate) fn file_rig_return(
    root: &Path,
    project: &str,
    card: &str,
    revision: u64,
    references: &[String],
    upload: &Path,
) -> R<Route> {
    let scope = staged_return::Scope::new(root, project, project, card, revision, references)?;
    let _catalog = crate::projects::lease(root, ".characters.lock")?;
    scope.load()?.capture_rig_return(&scope.folder, upload)
}

pub(crate) fn process_rig_return(
    root: &Path,
    project: &str,
    card: &str,
    revision: u64,
    references: &[String],
    expected_sha: &str,
) -> R<Route> {
    let scope = staged_return::Scope::new(root, project, project, card, revision, references)?;
    scope
        .load()?
        .verify_staged_rig_with_scope(&scope.folder, expected_sha, Some(&scope))
}

fn stage_input(path: &Path, output: &Path) -> R<Artifact> {
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("fbx"))
    {
        return Err("Choose a single binary FBX with a skeleton and skin weights. GLB and ZIP are not supported here.".into());
    }
    let mut input = marked(path)?;
    let size = input.metadata().map_err(err)?.len();
    if size < 32 || size > MAX_MODEL {
        return Err("Rig FBX file is empty, truncated, or too large.".into());
    }
    let mut magic = vec![0; FBX_MAGIC.len()];
    input.read_exact(&mut magic).map_err(err)?;
    if magic != FBX_MAGIC {
        return Err("Only a binary FBX rig return is supported.".into());
    }
    let mut destination = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(output)
        .map_err(err)?;
    destination.write_all(&magic).map_err(err)?;
    let remaining = size - magic.len() as u64;
    let copied = io::copy(&mut input.take(remaining + 1), &mut destination).map_err(err)?;
    if copied != remaining {
        return Err("Rig FBX changed during local capture.".into());
    }
    destination.sync_all().map_err(err)?;
    let mut sha = Sha256::new();
    if io::copy(&mut marked(output)?, &mut sha).map_err(err)? != size {
        return Err("Captured binary FBX length mismatch.".into());
    }
    let original: String = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .scan(0usize, |bytes, c| {
            *bytes += c.len_utf8();
            (*bytes <= 160).then_some(c)
        })
        .collect();
    let a = Artifact {
        sha256: format!("{:x}", sha.finalize()),
        original,
        extension: "fbx".into(),
        bytes: size,
        triangles: None,
    };
    if !artifact_shape(&a, "fbx") {
        return Err("Unusable captured rig FBX.".into());
    }
    Ok(a)
}

fn bounded_integer(value: &Value, key: &str, max: usize, nonzero: bool) -> R<usize> {
    let n = value[key]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| format!("Missing {key} rig evidence."))?;
    if n > max || (nonzero && n == 0) {
        return Err(format!("Invalid {key} rig evidence."));
    }
    Ok(n)
}

impl Route {
    pub fn returned_rig(&self) -> Option<&ReturnedRig> {
        self.rig
            .returned
            .current
            .and_then(|i| self.rig.returned.versions.get(i))
    }
    fn rig_submission(&self) -> Option<&RigSubmission> {
        let r = &self.rig.returned;
        r.submitted.and_then(|i| r.submissions.get(i))
    }
    pub(crate) fn staged_rig_fbx(&self) -> Option<&Artifact> {
        self.rig_submission().map(|r| &r.fbx)
    }
    pub(super) fn returned_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.rig
            .returned
            .versions
            .iter()
            .flat_map(ReturnedRig::artifacts)
            .chain(self.rig.returned.submissions.iter().map(|s| &s.fbx))
    }
    pub(super) fn reopen_returned(&mut self, phase: usize) {
        if phase <= 12 {
            self.rig.returned.current = None;
            self.rig.returned.submitted = None;
        }
    }
    pub(super) fn validate_returned(&self) -> R<()> {
        let r = &self.rig.returned;
        if r.versions.len() > MAX_RIG_REVISIONS
            || r.submissions.len() > MAX_RIG_REVISIONS
            || r.submitted.is_some() && self.rig_submission().is_none()
            || self.completed < 12 && r.submitted.is_some()
            || r.current.is_some() && self.returned_rig().is_none()
            || self.completed < 12 && r.current.is_some()
            || self.completed > 12 && r.current.is_none()
        {
            return Err("Invalid returned-rig history or approval.".into());
        }
        for submission in &r.submissions {
            let source = self
                .rig
                .handoffs
                .get(submission.handoff)
                .and_then(|h| self.rig.sources.get(h.source))
                .ok_or("Saved rig FBX lacks its source and handoff.")?;
            if !artifact_shape(&submission.fbx, "fbx")
                || submission.fbx.bytes < 32
                || submission.fbx.sha256 == source.mesh.sha256
            {
                return Err("Malformed saved rig FBX submission.".into());
            }
        }
        if let Some(s) = self.rig_submission()
            && (Some(s.handoff) != self.rig.handoff
                || self.returned_rig().is_some_and(|r| r.input != s.fbx))
        {
            return Err(
                "Saved rig FBX does not match the active handoff or checked candidate.".into(),
            );
        }
        for item in &r.versions {
            let handoff = self
                .rig
                .handoffs
                .get(item.handoff)
                .ok_or("Rig return has no associated handoff.")?;
            let source = self
                .rig
                .sources
                .get(handoff.source)
                .ok_or("Missing rig-source lineage.")?;
            if !artifact_shape(&item.input, "fbx")
                || !artifact_shape(&item.model, "blend")
                || !artifact_shape(&item.proof, "json")
                || !item.preview.valid(Slot::Return(0))
                || !(1..=MAX_BONES).contains(&item.bones)
                || item.max_influences == 0
                || item.max_influences > item.bones
                || item.weighted_vertices == 0
                || item.triangles != source.triangles
                || item.preview.triangles != Some(item.triangles)
            {
                return Err("Malformed returned rig or verification evidence.".into());
            }
        }
        if let Some(r) = self.returned_rig()
            && Some(r.handoff) != self.rig.handoff
        {
            return Err("Rig return belongs to a different manual handoff.".into());
        }
        Ok(())
    }

    pub(crate) fn capture_rig_return(&self, dir: &Path, upload: &Path) -> R<Self> {
        if self.completed != 12 {
            return Err("Complete the manual rig handoff before importing a returned FBX.".into());
        }
        let source = self
            .rig_source()
            .ok_or("Missing the approved rig source.")?;
        let handoff_index = self
            .rig
            .handoff
            .ok_or("Missing the exact manual rig handoff receipt.")?;
        let scratch = tempfile::Builder::new()
            .prefix("aetherflow-rig-import-")
            .tempdir()
            .map_err(err)?;
        let work = scratch.path().canonicalize().map_err(err)?;
        let out = work.join("outputs");
        fs::create_dir(&out).map_err(err)?;
        let path = out.join("returned.fbx");
        let input = stage_input(upload, &path)?;
        if input.sha256 == source.mesh.sha256 {
            return Err("This is the mesh-only upload, not the returned rig.".into());
        }
        let _lock = self.guard(dir)?;
        self.verify_manual_rig_continue(dir)?;
        let same = self
            .staged_rig_fbx()
            .or_else(|| self.returned_rig().map(|r| &r.input));
        if let Some(saved) = same.filter(|a| a.sha256 == input.sha256) {
            Self::copy_saved_return(dir, saved, io::sink())?;
            return Ok(self.clone());
        }
        if self.rig.returned.versions.len() >= MAX_RIG_REVISIONS
            || self.rig.returned.submissions.len() >= MAX_RIG_REVISIONS
        {
            return Err("Rig return history is full.".into());
        }
        let mut captured =
            store_output(dir, &work, &json!({"path":path,"hash":input.sha256}), "fbx")?;
        captured.original = input.original;
        let mut next = self.clone();
        let r = &mut next.rig.returned;
        r.current = None;
        r.submitted = Some(r.submissions.len());
        r.submissions.push(RigSubmission {
            fbx: captured,
            handoff: handoff_index,
        });
        next.save(dir)?;
        Ok(next)
    }

    fn copy_saved_return(dir: &Path, a: &Artifact, sink: impl Write) -> R<()> {
        let path = a.path(dir);
        let file = crate::projects::open_regular_member(dir, path.strip_prefix(dir).map_err(err)?)?;
        if crate::projects::stream(file, sink, a.bytes)?.1 != a.sha256 {
            return Err("Saved returned FBX failed its SHA-256 check.".into());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn verify_staged_rig(&self, dir: &Path, expected_sha: &str) -> R<Self> {
        self.verify_staged_rig_with_scope(dir, expected_sha, None)
    }
    fn verify_staged_rig_with_scope(
        &self,
        dir: &Path,
        expected_sha: &str,
        scope: Option<&staged_return::Scope>,
    ) -> R<Self> {
        if self.completed != 12 {
            return Err("Open the active returned rig stage before checking an FBX.".into());
        }
        let input = self
            .staged_rig_fbx()
            .filter(|a| a.sha256 == expected_sha)
            .ok_or("The saved FBX changed. Open the latest rig return.")?;
        let source = self
            .rig_source()
            .ok_or("Missing the approved rig-source baseline.")?;
        let handoff = self
            .rig_handoff_receipt()
            .ok_or("Missing manual rig handoff receipt.")?;
        let preflight = self.guard(dir)?;
        self.verify_manual_rig_continue(dir)?;
        if self.returned_rig().is_some() {
            self.verify_returned(dir)?;
            return Ok(self.clone());
        }
        if self.rig.returned.versions.len() >= MAX_RIG_REVISIONS {
            return Err("Rig return history is full.".into());
        }
        let tmp = tempfile::Builder::new()
            .prefix("aetherflow-rig-return-")
            .tempdir()
            .map_err(err)?;
        let work = tmp.path().canonicalize().map_err(err)?;
        let outputs = work.join("outputs");
        fs::create_dir(&outputs).map_err(err)?;
        let raw = work.join("returned.fbx");
        let copy = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&raw)
            .map_err(err)?;
        Self::copy_saved_return(dir, input, copy)?;
        drop(preflight);
        let baseline = work.join("baseline.blend");
        copy_checked(&source.baseline.path(dir), &baseline, &source.baseline)?;
        let req = json!({"mode":"restore-rig-materials","inputs":[{"path":raw,"hash":input.sha256,"source":"rigged"}],
            "baseline":baseline,"baselineHash":source.baseline.sha256, "outputDirectory":outputs,
            "report":work.join("report.json"),"tolerance":0.00001});
        let swap = blender_report(
            &work,
            &req,
            "restore-rig-materials",
            &[("rigged", input.sha256.clone())],
        )?;
        if swap["baselineHash"] != source.baseline.sha256
            || swap["geometryCorrespondenceProven"] != true
            || swap["mappedFaceCount"] != source.triangles
            || swap["rigWeightsActionsPreserved"] != true
            || swap["baselineCornerNormalsRestored"] != true
            || swap["tolerance"] != json!(0.00001)
            || swap["rigCoreBeforeHash"] != swap["rigCoreAfterHash"]
            || !swap["rigCoreBeforeHash"].as_str().is_some_and(valid_digest)
            || !swap["maxPositionError"]
                .as_f64()
                .is_some_and(|v| (0.0..=0.00001).contains(&v))
            || swap["globalAlignment"]["rotationGuessed"] != false
            || swap["restoredSurfaceHashes"].as_object().is_none_or(|m| {
                m.is_empty() || m.values().any(|v| !v.as_str().is_some_and(valid_digest))
            })
        {
            return Err("The returned geometry, surface map, or rig-preservation report did not match the frozen baseline.".into());
        }
        let files = rows(&swap, "outputs")?;
        if files.len() != 1 || files[0]["role"] != "restored-rig-model" {
            return Err("No verified restored rig BLEND.".into());
        }
        let restored = PathBuf::from(text(&files[0], "path")?);
        if restored.canonicalize().map_err(err)? != outputs.join("restored.blend")
            || marked(&restored)?.metadata().map_err(err)?.len() > MAX_MODEL
            || !valid_digest(text(&files[0], "hash")?)
        {
            return Err("Unsafe or oversized restored rig output.".into());
        }
        fs::write(work.join("stage13_verify.py"), VERIFY_RETURN).map_err(err)?;
        let preview_path = outputs.join("restored-preview.glb");
        let hashes = json!({"return":input.sha256,"baseline":source.baseline.sha256,"restored":files[0]["hash"]});
        let audit_path = work.join("rig-audit.json");
        write_json(
            &work.join("rig-audit-request.json"),
            &json!({"return":raw,"baseline":baseline,
            "restored":restored,"report":audit_path,"preview":preview_path,"hashes":hashes,"triangles":source.triangles,
            "rigCoreHash":swap["rigCoreBeforeHash"],"restoredSurfaceHashes":swap["restoredSurfaceHashes"],"alignment":swap["globalAlignment"]}),
        )?;
        let args = [
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--threads",
            "1",
            "--python-exit-code",
            "2",
            "--python",
            "stage13_verify.py",
            "--",
            "rig-audit-request.json",
        ]
        .map(std::ffi::OsStr::new);
        let status = run_blender(&work, &args, "rig-audit.log", Duration::from_secs(300));
        let audit = match json_read(&audit_path, 2 * 1024 * 1024) {
            Ok(p) => p,
            Err(e) => {
                status?;
                return Err(format!("Rig audit did not return verification: {e}"));
            }
        };
        if let Some(e) = audit["error"].as_str() {
            return Err(format!("Rig audit rejected the return: {e}"));
        }
        status?;
        if audit["schemaVersion"] != 1
            || audit["autoexec"] != "disabled"
            || audit["hashes"] != hashes
            || audit["rigCoreHash"] != swap["rigCoreBeforeHash"]
            || audit["triangles"] != source.triangles
            || audit["weightTolerance"] != json!(0.0001)
            || !audit["maxWeightError"]
                .as_f64()
                .is_some_and(|v| (0.0..=0.0001).contains(&v))
            || ![
                "reopenedRig",
                "rigCorePreserved",
                "surfaceAttributesReopened",
                "frozenMaterialsVerified",
                "previewIsRestPose",
            ]
            .iter()
            .all(|k| audit[*k] == true)
            || !audit["blenderVersion"]
                .as_str()
                .and_then(|s| s.split_whitespace().next())
                .is_some_and(ok_version)
            || audit["deformationQualityVerified"] != false
        {
            return Err("Independent saved rig audit did not confirm the round trip.".into());
        }
        let bones = bounded_integer(&audit, "bones", MAX_BONES, true)?;
        let vertices = bounded_integer(&audit, "vertices", 8_000_000, true)?;
        let max_influences = bounded_integer(&audit, "maxInfluences", bones, true)?;
        let actions = bounded_integer(&audit, "actions", 1024, false)?;
        let scene = glb::load_stream(preview_path.clone(), marked(&preview_path)?, None)?;
        if scene.triangles != source.triangles
            || scene.bones != bones
            || audit["previewHash"] != digest(&scene.bytes)
            || !scene.parts.iter().any(|p| {
                scene
                    .materials
                    .get(p.mat)
                    .is_some_and(|m| m.albedo.is_some())
            })
        {
            return Err(
                "The rest-pose preview lost mesh faces, the skin, or embedded materials.".into(),
            );
        }
        let preview = Artifact {
            sha256: text(&audit, "previewHash")?.to_owned(),
            original: "rig-rest-preview.glb".into(),
            extension: "glb".into(),
            bytes: scene.bytes.len() as u64,
            triangles: Some(scene.triangles),
        };
        let _catalog = scope
            .map(|scope| crate::projects::lease(scope.root, ".characters.lock"))
            .transpose()?;
        if let Some(scope) = scope
            && scope.load()? != *self
        {
            return Err("The production scope changed during rig verification.".into());
        }
        let _lock = self.guard(dir)?;
        self.verify_manual_rig_continue(dir)?;
        Self::copy_saved_return(dir, input, io::sink())?;
        let (_, hash) = crate::projects::stream(marked(&raw)?, io::sink(), input.bytes)?;
        if hash != input.sha256 {
            return Err("Working FBX changed during the rig check.".into());
        }
        let model = store_output(dir, &work, &files[0], "blend")?;
        let saved = input.clone();
        store_bytes(dir, &preview, &scene.bytes)?;
        let mut proof = audit;
        proof["mapping"] = json!({"triangles":swap["mappedFaceCount"],"maxPositionError":swap["maxPositionError"],
            "tolerance":swap["tolerance"],"alignment":swap["globalAlignment"],"surfaceHashes":swap["restoredSurfaceHashes"]});
        proof["handoffSha256"] = json!(handoff.sha256);
        proof["geometryBaselineSha256"] = json!(source.geometry.sha256);
        proof["surfaceBaselineSha256"] = json!(source.surface.sha256);
        let proof = store_json(dir, "rig-audit.json", &proof)?;
        let mut next = self.clone();
        let returned = ReturnedRig {
            input: saved,
            model,
            proof,
            preview,
            bones,
            weighted_vertices: vertices,
            triangles: source.triangles,
            max_influences,
            actions,
            handoff: self.rig.handoff.unwrap(),
        };
        next.rig.returned.current = Some(next.rig.returned.versions.len());
        next.rig.returned.versions.push(returned);
        next.save(dir)?;
        Ok(next)
    }
    pub(crate) fn verify_returned(&self, dir: &Path) -> R<()> {
        let rig = self
            .returned_rig()
            .ok_or("A valid returned rig must be imported and reviewed first.")?;
        let handoff = self
            .rig_handoff_receipt()
            .ok_or("Missing manual rig handoff.")?;
        let source = self
            .rig_source()
            .ok_or("Missing verified rig-source baseline.")?;
        for a in rig.artifacts().chain(source.artifacts()).chain([handoff]) {
            check_artifact(dir, a)?;
        }
        Ok(())
    }
    pub fn export_rig_evidence(&self, dir: &Path, target: &Path) -> R<PathBuf> {
        self.verify_returned(dir)?;
        let r = self.returned_rig().unwrap();
        let target = dir_for_export(target)?;
        let _lock = self.guard(dir)?;
        let bundle = tempfile::Builder::new()
            .prefix("Restored-Rig-")
            .tempdir_in(&target)
            .map_err(err)?;
        let mut files = vec![];
        for (name, a) in [
            ("restored-rig.blend", &r.model),
            ("rig-audit.json", &r.proof),
        ] {
            copy_checked(&a.path(dir), &bundle.path().join(name), a)?;
            files.push(json!({"path":name,"sha256":a.sha256,"bytes":a.bytes}));
        }
        write_json(
            &bundle.path().join("manifest.json"),
            &json!({"format":1,"files":files,
            "approved":self.completed>12,"deformationQualityVerified":false}),
        )?;
        sync_dir(bundle.path());
        let out = bundle.keep();
        sync_dir(&target);
        Ok(out)
    }
}
