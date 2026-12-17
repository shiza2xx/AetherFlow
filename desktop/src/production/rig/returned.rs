//! FBX return bound to one exact local rig handoff. No external service calls.
use super::*;
use crate::production::groups::{CONTRACT as SURFACE_CONTRACT, HELPER as SURFACE_HELPER};

const VERIFY_RETURN: &str = include_str!("../stage13_verify.py");
const FBX_MAGIC: &[u8] = b"Kaydara FBX Binary  \x00\x1a\x00";
const MAX_BONES: usize = 1024;

fn stage_audit_scripts(work: &Path) -> R<()> {
    // The independent verifier imports these exact bundled modules from its
    // own scratch directory. It never needs a project or checkout Python path.
    for (name, script) in [
        ("stage13_verify.py", VERIFY_RETURN),
        ("guided_surface_tools.py", SURFACE_HELPER),
        ("group_contract.py", SURFACE_CONTRACT),
        ("preservation_fingerprint.py", FINGERPRINT),
    ] {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(work.join(name))
            .map_err(err)?;
        file.write_all(script.as_bytes()).map_err(err)?;
    }
    Ok(())
}

fn run_rig_audit(work: &Path) -> R<()> {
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
    run_blender(work, &args, "rig-audit.log", Duration::from_secs(300))
}

#[cfg(test)]
mod audit_bundle_tests {
    use super::*;

    #[test]
    fn returned_rig_audit_stages_only_exact_bundled_scripts() {
        let scratch = tempfile::tempdir().unwrap();
        let work = scratch.path();
        stage_audit_scripts(work).unwrap();
        // Never reuse an unexpected preexisting module in the worker folder.
        assert!(stage_audit_scripts(work).is_err());
        assert_eq!(fs::read_dir(work).unwrap().count(), 4);
        for (name, expected) in [
            ("stage13_verify.py", VERIFY_RETURN),
            ("guided_surface_tools.py", SURFACE_HELPER),
            ("group_contract.py", SURFACE_CONTRACT),
            ("preservation_fingerprint.py", FINGERPRINT),
        ] {
            assert_eq!(fs::read(work.join(name)).unwrap(), expected.as_bytes());
        }
    }

    #[test]
    #[ignore = "requires the local Blender 5.3 CLI"]
    fn returned_rig_audit_cli_imports_bundle_and_refuses_changed_input() {
        let scratch = tempfile::tempdir().unwrap();
        let work = scratch.path().canonicalize().unwrap();
        blender_version(&work).unwrap();
        stage_audit_scripts(&work).unwrap();
        let raw = work.join("returned.fbx");
        let baseline = work.join("baseline.blend");
        let restored = work.join("restored.blend");
        let preview = work.join("preview.glb");
        let report = work.join("rig-audit.json");
        for path in [&raw, &baseline, &restored] {
            fs::write(path, b"deliberate changed audit input").unwrap();
        }
        write_json(
            &work.join("rig-audit-request.json"),
            &json!({"return":raw,"baseline":baseline,"restored":restored,
                "report":report,"preview":preview,
                "hashes":{"return":"0".repeat(64),"baseline":"0".repeat(64),"restored":"0".repeat(64)}
            }),
        )
        .unwrap();
        assert!(run_rig_audit(&work).is_err());
        assert_eq!(
            json_read(&report, 4096).unwrap(),
            json!({"error":"Rig audit received a changed input."})
        );
        assert!(!preview.exists());
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReturnedState {
    versions: Vec<ReturnedRig>,
    current: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    submissions: Vec<RigSubmission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submitted: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    restorations: Vec<RigRestoration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored: Option<usize>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RigSubmission {
    fbx: Artifact,
    handoff: usize,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RigRestoration {
    pub model: Artifact,
    pub proof: Artifact,
    submission: usize,
    from_revision: u64,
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
        || route
            .rig_restoration()
            .is_some_and(|r| audit["restorationProofSha256"] != r.proof.sha256)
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
    let mut stamps = vec![
        (receipt, receipt_stamp),
        (&returned.proof, audit_stamp),
        (&returned.input, fbx_stamp),
        (&returned.model, model_stamp),
    ];
    if let Some(saved) = route.rig_restoration() {
        let stamp = scope.verify(&saved.proof, io::sink(), "material mapping proof")?;
        route.read_restoration(
            &scope.root.join(&scope.folder),
            saved,
            source,
            &returned.input,
            receipt,
        )?;
        stamps.push((&saved.proof, stamp));
    }
    scope.recheck(&ref_ids, &route, &stamps)?;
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

pub(crate) fn restore_rig_return(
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
        .restore_staged_rig(&scope.folder, expected_sha, Some(&scope))
}

pub(crate) fn audit_rig_return(
    root: &Path,
    project: &str,
    card: &str,
    revision: u64,
    references: &[String],
    expected_proof: &str,
) -> R<Route> {
    let scope = staged_return::Scope::new(root, project, project, card, revision, references)?;
    scope
        .load()?
        .audit_restored_rig(&scope.folder, expected_proof, Some(&scope))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AuditReceiveRigMcp {
    project_id: String,
    id: String,
    expected_revision: u64,
    step_key: ReceiveRigStep,
    expected_mapping_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ReceiveRigStep {
    ReceiveRig,
}

pub(crate) fn audit_receive_rig_mcp(
    root: &Path,
    session: &str,
    req: AuditReceiveRigMcp,
) -> R<Value> {
    if req.project_id != session {
        return Err("The requested project does not match this session.".into());
    }
    let ReceiveRigStep::ReceiveRig = req.step_key;
    let initial = RigMcpScope::new(root, session, &req.id, req.expected_revision)?;
    let (source, before) = initial.load()?;
    let mapping = before.rig_restoration().filter(|_| before.completed == 12)
        .ok_or("Save restored materials on the filed FBX at Receive rig before running its audit.")?;
    if mapping.proof.sha256 != req.expected_mapping_sha256 {
        return Err("Select the exact current material mapping SHA-256.".into());
    }
    let next = audit_rig_return(
        root, session, &req.id, req.expected_revision, &source, &req.expected_mapping_sha256,
    )?;
    let saved = next.returned_rig().ok_or("The returned rig audit was not saved.")?;
    let after = RigMcpScope::new(root, session, &req.id, next.revision)?;
    let model_stamp = after.verify(&saved.model, io::sink(), "restored rig BLEND")?;
    let audit_stamp = after.verify(&saved.proof, io::sink(), "returned rig audit")?;
    let preview_stamp = after.verify(&saved.preview, io::sink(), "rest-pose GLB preview")?;
    after.recheck(&source, &next, &[
        (&saved.model, model_stamp), (&saved.proof, audit_stamp), (&saved.preview, preview_stamp),
    ])?;
    Ok(json!({
        "projectId":session,"id":req.id,"stepKey":"receive-rig","workflowRevision":next.revision,
        "completed":next.completed,"auditSha256":saved.proof.sha256,"previewSha256":saved.preview.sha256,
        "mappingSha256":mapping.proof.sha256,"restoredBlendSha256":saved.model.sha256,
        "bones":saved.bones,"weightedVertices":saved.weighted_vertices,
        "triangles":saved.triangles,"maxInfluences":saved.max_influences,"actions":saved.actions,
        "reused":next.revision==before.revision,"approved":false,"stageAdvanced":false,
        "deformationQualityVerified":false,"unityImportVerified":false
    }))
}

const RIG_RETURN_INBOX: &str = "production-model-inbox";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StageRigReturnMcp {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_handoff_sha256: String,
    relative_path: String,
    expected_sha256: String,
}

fn returned_fbx_member(path: &str) -> R<&Path> {
    let name = path.strip_prefix("production-model-inbox/")
        .and_then(staged_return::plain_basename)
        .ok_or("Use production-model-inbox/<filename>.fbx, with no subfolders.")?;
    if !name.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("fbx")) {
        return Err("Select one binary FBX in the production-model-inbox.".into());
    }
    Ok(Path::new(path))
}

#[cfg(test)]
#[test]
fn returned_fbx_member_rejects_non_local_or_wrong_format_paths() {
    assert!(returned_fbx_member("production-model-inbox/Риг.fbx").is_ok());
    for name in [
        "/production-model-inbox/model.fbx", "production-model-inbox/../model.fbx",
        "production-model-inbox/path/model.fbx", "production-model-inbox/model.glb",
        "production-model-inbox/model.fbx/.", "production-model-inbox/C:model.fbx",
        "production-model-inbox/path\\model.fbx", "model.fbx",
    ] {
        assert!(returned_fbx_member(name).is_err(), "{name}");
    }
}

pub(crate) fn stage_rig_return_mcp(root: &Path, session: &str, req: StageRigReturnMcp) -> R<Value> {
    if req.project_id != session {
        return Err("The requested project does not match this session.".into());
    }
    let initial = RigMcpScope::new(root, session, &req.id, req.expected_revision)?;
    let (source, before) = initial.load()?;
    let receipt = before.rig_handoff_receipt().filter(|_| before.completed == 12)
        .ok_or("Complete the manual rig handoff before filing a returned FBX.")?;
    if receipt.sha256 != req.expected_handoff_sha256 {
        return Err("Select the exact manual rig handoff SHA-256.".into());
    }
    if !valid_digest(&req.expected_sha256) {
        return Err("Supply the exact binary FBX SHA-256.".into());
    }
    let member = returned_fbx_member(&req.relative_path)?;
    if before.staged_rig_fbx().is_some_and(|a| a.sha256 != req.expected_sha256)
        || before.returned_rig().is_some_and(|r| r.input.sha256 != req.expected_sha256)
    {
        return Err("Another FBX is already filed for this handoff. Nothing was replaced.".into());
    }
    let scope = staged_return::Scope::new(
        root, session, &req.project_id, &req.id, req.expected_revision, &source,
    )?;
    let input = scope.open_inbox(member)?;
    let stamp = input.metadata().map_err(|_| "Cannot inspect the exact inbox FBX.")?;
    let next = before.capture_rig_return_checked(
        &scope.folder,
        |path| {
            let a = stage_input_reader(member, input, path)?;
            if a.sha256 != req.expected_sha256 || a.bytes != stamp.len() {
                return Err("The selected inbox FBX SHA-256 or size does not match.".into());
            }
            Ok(a)
        },
        || {
            let locks = scope.lock_for_commit(&before)?;
            let after = scope.open_inbox(member)?.metadata().map_err(|_| "Cannot recheck the inbox FBX.")?;
            if !crate::viewer_inspect::same_object(&stamp, &after) {
                return Err("The selected inbox FBX changed during capture.".into());
            }
            Ok(locks)
        },
    )?;
    let saved = next.staged_rig_fbx()
        .or_else(|| next.returned_rig().map(|r| &r.input))
        .ok_or("The returned FBX was not filed.")?;
    Ok(json!({
        "projectId":session,"id":req.id,"workflowRevision":next.revision,"completed":next.completed,
        "handoffSha256":receipt.sha256,"returnedFbxSha256":saved.sha256,"sizeBytes":saved.bytes,
        "status":"filed","reused":before.revision==next.revision,"materialsRestored":next.rig_restoration().is_some(),
        "auditCompleted":next.returned_rig().is_some(),"approved":false,"stageAdvanced":false,
    }))
}

impl Route {
    pub(crate) fn rig_return_filing_pins(&self) -> Option<Value> {
        if self.completed != 12 {
            return None;
        }
        let receipt = self.rig_handoff_receipt()?;
        Some(json!({
            "expectedHandoffSha256":receipt.sha256,"inbox":RIG_RETURN_INBOX,
            "relativePathExample":"production-model-inbox/returned.fbx",
            "currentFbxSha256":self.staged_rig_fbx().map(|a| &a.sha256),
            "maxInputBytes":MAX_MODEL,
        }))
    }
}

fn stage_input(path: &Path, output: &Path) -> R<Artifact> {
    if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("fbx")) {
        return Err("Choose a single binary FBX with a skeleton and skin weights. GLB and ZIP are not supported here.".into());
    }
    stage_input_reader(path, marked(path)?, output)
}

fn stage_input_reader(path: &Path, mut input: File, output: &Path) -> R<Artifact> {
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

// Python emits 1e-05; the JSON fast parser can differ by a floating-point
// rounding bit from the decimal literal. This is not a geometric allowance.
fn matches_fixed_tolerance(value: &Value, expected: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|actual| (actual - expected).abs() <= 4. * f64::EPSILON * expected.abs())
}

#[cfg(test)]
#[test]
fn fixed_tolerance_accepts_equivalent_python_scientific_notation_only() {
    let same: Value = serde_json::from_str("1e-05").unwrap();
    let larger: Value = serde_json::from_str("1.00001e-05").unwrap();
    assert!(matches_fixed_tolerance(&same, 0.00001));
    assert!(!matches_fixed_tolerance(&larger, 0.00001));
}

fn validate_restoration_mapping(swap: &Value, source: &RigSource, input: &Artifact) -> R<()> {
    if swap["baselineHash"] != source.baseline.sha256
        || swap["schemaVersion"] != 1
        || swap["ok"] != true
        || swap["mode"] != "restore-rig-materials"
        || swap["autoexec"] != "disabled"
        || swap["inputHashes"] != json!([input.sha256])
        || swap["sourceHashes"] != json!({"rigged":input.sha256})
        || !swap["blenderVersion"]
            .as_str()
            .and_then(|v| v.split_whitespace().next())
            .is_some_and(ok_version)
        || swap["geometryCorrespondenceProven"] != true
        || swap["mappedFaceCount"] != source.triangles
        || swap["rigWeightsActionsPreserved"] != true
        || swap["baselineCornerNormalsRestored"] != true
        || !matches_fixed_tolerance(&swap["tolerance"], 0.00001)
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
    Ok(())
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
    pub(crate) fn rig_restoration(&self) -> Option<&RigRestoration> {
        let r = &self.rig.returned;
        r.restored.and_then(|i| r.restorations.get(i))
    }
    pub(super) fn returned_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.rig
            .returned
            .versions
            .iter()
            .flat_map(ReturnedRig::artifacts)
            .chain(self.rig.returned.submissions.iter().map(|s| &s.fbx))
            .chain(
                self.rig
                    .returned
                    .restorations
                    .iter()
                    .flat_map(|r| [&r.model, &r.proof]),
            )
    }
    pub(super) fn reopen_returned(&mut self, phase: usize) {
        if phase <= 12 {
            self.rig.returned.current = None;
            self.rig.returned.submitted = None;
            self.rig.returned.restored = None;
        }
    }
    pub(super) fn validate_returned(&self, revision: u64) -> R<()> {
        let r = &self.rig.returned;
        if r.versions.len() > MAX_RIG_REVISIONS
            || r.submissions.len() > MAX_RIG_REVISIONS
            || r.restorations.len() > MAX_RIG_REVISIONS
            || r.restored.is_some() && self.rig_restoration().is_none()
            || self.completed < 12 && r.restored.is_some()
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
        for saved in &r.restorations {
            if r.submissions.get(saved.submission).is_none()
                || saved.from_revision >= revision
                || !artifact_shape(&saved.model, "blend")
                || !artifact_shape(&saved.proof, "json")
            {
                return Err("Malformed saved material restoration.".into());
            }
        }
        if let Some(saved) = self.rig_restoration()
            && (Some(saved.submission) != r.submitted
                || self
                    .returned_rig()
                    .is_some_and(|rig| rig.model != saved.model))
        {
            return Err("Material restoration no longer belongs to the active rig return.".into());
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
        self.capture_rig_return_checked(dir, |out| stage_input(upload, out), || self.guard(dir))
    }

    fn capture_rig_return_checked<G>(
        &self, dir: &Path, stage: impl FnOnce(&Path) -> R<Artifact>,
        lock_for_commit: impl FnOnce() -> R<G>,
    ) -> R<Self> {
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
        let input = stage(&path)?;
        if input.sha256 == source.mesh.sha256 {
            return Err("This is the mesh-only upload, not the returned rig.".into());
        }
        let _lock = lock_for_commit()?;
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
        r.restored = None;
        r.submitted = Some(r.submissions.len());
        r.submissions.push(RigSubmission {
            fbx: captured,
            handoff: handoff_index,
        });
        next.save(dir)?;
        Ok(next)
    }

    fn copy_saved_return(dir: &Path, a: &Artifact, sink: impl Write) -> R<()> {
        Self::copy_checked_member(dir, a, sink, "Saved returned FBX")
    }
    fn copy_checked_member(dir: &Path, a: &Artifact, sink: impl Write, label: &str) -> R<()> {
        let path = a.path(dir);
        let file = crate::projects::open_regular_member(dir, path.strip_prefix(dir).map_err(err)?)?;
        if crate::projects::stream(file, sink, a.bytes)?.1 != a.sha256 {
            return Err(format!("{label} failed its SHA-256 check."));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn verify_staged_rig(&self, dir: &Path, expected_sha: &str) -> R<Self> {
        let restored = self.restore_staged_rig(dir, expected_sha, None)?;
        if restored.returned_rig().is_some() {
            return Ok(restored);
        }
        let proof = restored
            .rig_restoration()
            .ok_or("Missing material restoration.")?
            .proof
            .sha256
            .clone();
        restored.audit_restored_rig(dir, &proof, None)
    }
    fn restore_staged_rig(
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
        if let Some(saved) = self.rig_restoration() {
            self.read_restoration(dir, saved, source, input, handoff)?;
            Self::copy_checked_member(dir, &saved.model, io::sink(), "Restored rig BLEND")?;
            return Ok(self.clone());
        }
        if self.rig.returned.versions.len() >= MAX_RIG_REVISIONS
            || self.rig.returned.restorations.len() >= MAX_RIG_REVISIONS
        {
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
        validate_restoration_mapping(&swap, source, input)?;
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
        let _catalog = scope
            .map(|s| crate::projects::lease(s.root, ".characters.lock"))
            .transpose()?;
        if let Some(scope) = scope
            && scope.load()? != *self
        {
            return Err("The production scope changed during material restoration.".into());
        }
        let _lock = self.guard(dir)?;
        self.verify_manual_rig_continue(dir)?;
        Self::copy_saved_return(dir, input, io::sink())?;
        let (_, hash) = crate::projects::stream(marked(&raw)?, io::sink(), input.bytes)?;
        if hash != input.sha256 {
            return Err("Working FBX changed during material restoration.".into());
        }
        let model = store_output(dir, &work, &files[0], "blend")?;
        let submission = self
            .rig
            .returned
            .submitted
            .ok_or("Missing raw FBX revision.")?;
        let mut proof = swap;
        proof.as_object_mut().unwrap().remove("outputs");
        proof["restorationBinding"] = json!({
            "submission":submission, "fromRevision":self.revision, "rawFbxSha256":input.sha256,
            "modelSha256":model.sha256,"handoffSha256":handoff.sha256,"rigSourceSha256":source.mesh.sha256,
            "fitSha256":source.fit,"fitReportSha256":source.fit_report,"partitionSha256":source.partition,
            "geometryBaselineSha256":source.geometry.sha256,"surfaceBaselineSha256":source.surface.sha256,
        });
        let proof = store_json(dir, "rig-material-mapping.json", &proof)?;
        let mut next = self.clone();
        let r = &mut next.rig.returned;
        r.restored = Some(r.restorations.len());
        r.restorations.push(RigRestoration {
            model,
            proof,
            submission,
            from_revision: self.revision,
        });
        next.save(dir)?;
        Ok(next)
    }

    fn read_restoration(
        &self,
        dir: &Path,
        saved: &RigRestoration,
        source: &RigSource,
        input: &Artifact,
        handoff: &Artifact,
    ) -> R<Value> {
        if saved.proof.bytes > MAX_REPORT {
            return Err("Material mapping proof is too large.".into());
        }
        let mut bytes = Vec::new();
        Self::copy_checked_member(dir, &saved.proof, &mut bytes, "Material mapping proof")?;
        let swap: Value = serde_json::from_slice(&bytes).map_err(err)?;
        let binding = json!({
            "submission":saved.submission, "fromRevision":saved.from_revision,"rawFbxSha256":input.sha256,
            "modelSha256":saved.model.sha256,"handoffSha256":handoff.sha256,"rigSourceSha256":source.mesh.sha256,
            "fitSha256":source.fit,"fitReportSha256":source.fit_report,"partitionSha256":source.partition,
            "geometryBaselineSha256":source.geometry.sha256,"surfaceBaselineSha256":source.surface.sha256,
        });
        if swap["restorationBinding"] != binding {
            return Err(
                "Material mapping proof does not bind this exact saved restoration.".into(),
            );
        }
        validate_restoration_mapping(&swap, source, input)?;
        Ok(swap)
    }

    fn audit_restored_rig(
        &self,
        dir: &Path,
        expected_proof: &str,
        scope: Option<&staged_return::Scope>,
    ) -> R<Self> {
        if self.completed != 12 {
            return Err("Open the active returned rig stage to run its audit.".into());
        }
        let saved = self
            .rig_restoration()
            .filter(|r| r.proof.sha256 == expected_proof)
            .ok_or("Restore materials on the current FBX before auditing this version.")?;
        let input = self
            .staged_rig_fbx()
            .ok_or("Missing the exact FBX revision.")?;
        let source = self
            .rig_source()
            .ok_or("Missing the approved rig-source baseline.")?;
        let handoff = self
            .rig_handoff_receipt()
            .ok_or("Missing manual rig handoff receipt.")?;
        let preflight = self.guard(dir)?;
        self.verify_manual_rig_continue(dir)?;
        let swap = self.read_restoration(dir, saved, source, input, handoff)?;
        if self.returned_rig().is_some() {
            self.verify_returned(dir)?;
            return Ok(self.clone());
        }
        if self.rig.returned.versions.len() >= MAX_RIG_REVISIONS {
            return Err("Rig return history is full.".into());
        }
        let tmp = tempfile::Builder::new()
            .prefix("aetherflow-rig-audit-")
            .tempdir()
            .map_err(err)?;
        let work = tmp.path().canonicalize().map_err(err)?;
        let outputs = work.join("outputs");
        fs::create_dir(&outputs).map_err(err)?;
        let raw = work.join("returned.fbx");
        let baseline = work.join("baseline.blend");
        let restored = work.join("restored.blend");
        let create = |path: &Path| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(err)
        };
        Self::copy_saved_return(dir, input, create(&raw)?)?;
        Self::copy_checked_member(dir, &source.baseline, create(&baseline)?, "Rig baseline")?;
        Self::copy_checked_member(dir, &saved.model, create(&restored)?, "Restored rig BLEND")?;
        drop(preflight);
        blender_version(&work)?;
        stage_audit_scripts(&work)?;
        let preview_path = outputs.join("restored-preview.glb");
        let hashes = json!({"return":input.sha256,"baseline":source.baseline.sha256,"restored":saved.model.sha256});
        let audit_path = work.join("rig-audit.json");
        write_json(
            &work.join("rig-audit-request.json"),
            &json!({"return":raw,"baseline":baseline,
            "restored":restored,"report":audit_path,"preview":preview_path,"hashes":hashes,"triangles":source.triangles,
            "rigCoreHash":swap["rigCoreBeforeHash"],"restoredSurfaceHashes":swap["restoredSurfaceHashes"],"alignment":swap["globalAlignment"]}),
        )?;
        let status = run_rig_audit(&work);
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
            || !matches_fixed_tolerance(&audit["weightTolerance"], 0.0001)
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
        Self::copy_checked_member(dir, &saved.model, io::sink(), "Restored rig BLEND")?;
        self.read_restoration(dir, saved, source, input, handoff)?;
        let model = saved.model.clone();
        store_bytes(dir, &preview, &scene.bytes)?;
        let mut proof = audit;
        proof["mapping"] = json!({"triangles":swap["mappedFaceCount"],"maxPositionError":swap["maxPositionError"],
            "tolerance":swap["tolerance"],"alignment":swap["globalAlignment"],"surfaceHashes":swap["restoredSurfaceHashes"]});
        proof["restorationProofSha256"] = json!(saved.proof.sha256);
        proof["handoffSha256"] = json!(handoff.sha256);
        proof["geometryBaselineSha256"] = json!(source.geometry.sha256);
        proof["surfaceBaselineSha256"] = json!(source.surface.sha256);
        let proof = store_json(dir, "rig-audit.json", &proof)?;
        let mut next = self.clone();
        let returned = ReturnedRig {
            input: input.clone(),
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
        if let Some(saved) = self.rig_restoration() {
            self.read_restoration(dir, saved, source, &rig.input, handoff)?;
            let mut bytes = Vec::new();
            if rig.proof.bytes > 2 * 1024 * 1024 {
                return Err("Saved rig audit is too large.".into());
            }
            Self::copy_checked_member(dir, &rig.proof, &mut bytes, "Saved rig audit")?;
            let audit: Value = serde_json::from_slice(&bytes).map_err(err)?;
            if audit["restorationProofSha256"] != saved.proof.sha256 {
                return Err("Saved rig audit belongs to another material restoration.".into());
            }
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
