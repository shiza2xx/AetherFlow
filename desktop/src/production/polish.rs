//! Texture repair retains the original rig and every audited candidate.
use super::{groups::*, *};
use serde_json::{Value, json};
use std::time::Duration;

mod material_evidence;
mod preview_status;
pub(crate) use material_evidence::{MaterialEvidenceRequest, read_material_evidence};
pub(crate) use preview_status::{PreviewRetryRequest, PreviewStatusRequest, read_preview_status, retry_saved_rig_preview};
mod workbench;
use workbench::Corrections;
pub(crate) use workbench::{
    ManagedEditor, ManagedEditorKey, managed_working_sha, ReauditScopedWorkbenchMcp, reaudit_scoped_workbench,
    BeginCharacterCorrection, CharacterCorrectionReview, CharacterWorkingCopy, EditorOpen,
    SubmitCharacterWorkbench, ReauditWorkbenchMcp, reaudit_saved_workbench_mcp,
    begin_character_correction, character_workbench_context,
    submit_character_workbench,
};
#[cfg(test)]
pub(crate) use workbench::TestEditorRequest;

const TEXTURE: &str = include_str!("stage14_texture.py");
const RIG_AUDIT: &str = include_str!("stage13_verify.py");
const SURFACE: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/guided_surface_tools.py"
);
const CONTRACT: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/group_contract.py"
);
const FINGERPRINT: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/preservation_fingerprint.py"
);
const MAX_CANDIDATES: usize = 12;
const MAX_TARGETS: usize = 128;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PolishState {
    scan: Option<TextureScan>,
    versions: Vec<TextureCandidate>,
    current: Option<usize>,
    #[serde(default, skip_serializing_if = "Corrections::empty")]
    corrections: Corrections,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextureTarget {
    pub material: String,
    pub channel: String,
    node: String,
    index: usize,
    pub width: u32,
    pub height: u32,
    #[serde(rename = "colorSpace")]
    color_space: String,
    #[serde(rename = "payloadSha256")]
    payload_sha256: String,
}
fn label(s: &str, n: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= n && !s.chars().any(char::is_control)
}
impl TextureTarget {
    fn valid(&self) -> bool {
        label(&self.material, 128)
            && label(&self.node, 128)
            && label(&self.color_space, 64)
            && self.index < 4096
            && (1..=8192).contains(&self.width)
            && (1..=8192).contains(&self.height)
            && valid_digest(&self.payload_sha256)
            && matches!(self.channel.as_str(), "base-color" | "normal")
            && (self.channel != "normal" || self.color_space == "Non-Color")
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TextureScan {
    source: String,
    targets: Vec<TextureTarget>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextureCandidate {
    pub model: Artifact,
    pub preview: Artifact,
    pub before_preview: Artifact,
    pub report: Artifact,
    pub target: Option<TextureTarget>,
    pub png: Option<Artifact>,
    origin: String,
    parent: String,
}
impl TextureCandidate {
    fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        [
            &self.model,
            &self.preview,
            &self.before_preview,
            &self.report,
        ]
        .into_iter()
        .chain(self.png.iter())
    }
}
pub(super) fn polish_request(work: &Path, script: &str, mode: &str, v: &Value) -> R<Value> {
    polish_request_observed(work, script, mode, v, None, None)
}

pub(super) fn polish_request_observed(
    work: &Path, script: &str, mode: &str, v: &Value,
    spawned: Option<&mut dyn FnMut() -> R<()>>,
    control: Option<&super::blender_job_control::ExportControl>,
) -> R<Value> {
    let path = work.join(format!("{mode}.json"));
    let report = work.join(format!("{mode}-report.json"));
    let mut v = v.clone();
    v["mode"] = json!(mode);
    v["report"] = json!(report);
    write_json(&path, &v)?;
    let name = path.file_name().unwrap();
    let mut args = [
        "--background",
        "--factory-startup",
        "--disable-autoexec",
        "--threads",
        "1",
        "--python-exit-code",
        "2",
        "--python",
        script,
        "--",
    ]
    .map(std::ffi::OsStr::new)
    .to_vec();
    args.push(name);
    let status = run_blender_observed(
        work,
        &args,
        &format!("{mode}.log"),
        Duration::from_secs(300),
        spawned,
        control,
    );
    let proof = match json_read(&report, 2 * 1024 * 1024) {
        Ok(v) => v,
        Err(e) => {
            status?;
            return Err(format!("Polish operation did not return verification: {e}"));
        }
    };
    if let Some(e) = proof["error"].as_str() {
        return Err(format!("Polish operation rejected: {e}"));
    }
    status?;
    if proof["format"] != 1
        || proof["mode"] != mode
        || proof["autoexec"] != "disabled"
        || proof["sourceHash"] != v["inputHash"]
        || !proof["blenderVersion"]
            .as_str()
            .and_then(|v| v.split_whitespace().next())
            .is_some_and(ok_version)
    {
        return Err("Polish tool response did not match the live job.".into());
    }
    Ok(proof)
}
pub(super) fn setup_polish(work: &Path) -> R<()> {
    blender_version(work)?;
    for (name, content) in [
        ("stage14_texture.py", TEXTURE),
        (
            "scoped_texture_policy.py",
            include_str!("scoped_texture_policy.py"),
        ),
        (
            "scoped_texture_capture.py",
            include_str!("scoped_texture_capture.py"),
        ),
        (
            "workbench_audit.py",
            include_str!(
                "../../../app/docs/skills/aetherflow-character-pipeline/scripts/workbench_audit.py"
            ),
        ),
        (
            "validate_workflow.py",
            include_str!(
                "../../../app/docs/skills/atelier-character-pipeline/scripts/validate_workflow.py"
            ),
        ),
        ("texture_graph.py", include_str!("../texture_graph.py")),
        ("stage13_verify.py", RIG_AUDIT),
        ("guided_surface_tools.py", SURFACE),
        ("group_contract.py", CONTRACT),
        ("preservation_fingerprint.py", FINGERPRINT),
    ] {
        fs::write(work.join(name), content).map_err(err)?;
    }
    fs::create_dir(work.join("outputs")).map_err(err)
}
fn read_png(path: &Path, target: &TextureTarget) -> R<(Artifact, Vec<u8>)> {
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("png"))
    {
        return Err("Choose a lossless PNG for the selected texture map.".into());
    }
    let file = marked(path)?;
    if file.metadata().map_err(err)?.len() > MAX_IMAGE {
        return Err("Texture PNG exceeds 32 MiB.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_IMAGE {
        return Err("Texture PNG is empty or more than 32 MiB.".into());
    }
    let mut reader =
        image::ImageReader::with_format(io::Cursor::new(&bytes), image::ImageFormat::Png);
    let mut limit = image::Limits::default();
    limit.max_image_width = Some(target.width);
    limit.max_image_height = Some(target.height);
    limit.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limit);
    let image = reader
        .decode()
        .map_err(|_| "PNG is invalid or does not match the selected texture dimensions.")?;
    if image.width() != target.width || image.height() != target.height {
        return Err(format!(
            "Expected PNG dimensions {} × {} for {}.",
            target.width, target.height, target.material
        ));
    }
    let sha256 = digest(&bytes);
    if sha256 == target.payload_sha256 {
        return Err("That PNG is already assigned to the selected map.".into());
    }
    Ok((
        Artifact {
            sha256,
            original: "replacement.png".into(),
            extension: "png".into(),
            bytes: bytes.len() as u64,
            triangles: None,
        },
        bytes,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AuditTextureKeepMcp {
    project_id: String,
    id: String,
    expected_revision: u64,
    step_key: TextureAuditStep,
    choice: TextureAuditChoice,
    expected_texture_base_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum TextureAuditStep {
    TextureRepair,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum TextureAuditChoice {
    Keep,
}

pub(crate) fn audit_texture_keep_mcp(
    root: &Path,
    session: &str,
    req: AuditTextureKeepMcp,
) -> R<Value> {
    if req.project_id != session {
        return Err("The requested project does not match this session.".into());
    }
    let TextureAuditStep::TextureRepair = req.step_key;
    let TextureAuditChoice::Keep = req.choice;
    let initial = super::rig::RigMcpScope::new(root, session, &req.id, req.expected_revision)?;
    let (references, before) = initial.load()?;
    let exact = before.texture_keep_prepare_pin()
        .ok_or("Use active Texture repair and finish reviewing earlier material candidates first.")?;
    if exact != req.expected_texture_base_sha256 {
        return Err("Select the exact verified texture base BLEND SHA-256.".into());
    }
    let scope = super::staged_return::Scope::new(
        root, session, &req.project_id, &req.id, req.expected_revision, &references,
    )?;
    if scope.load()? != before {
        return Err("The texture base or source changed. Read the workflow again.".into());
    }
    let next = before.repair_texture_checked(&scope.folder, None, || scope.lock_for_commit(&before))?;
    let saved = next.texture_candidate().ok_or("The audited texture candidate was not saved.")?;
    if saved.model.sha256 != exact {
        return Err("The preserved texture candidate differs from the verified base.".into());
    }
    Ok(json!({
        "projectId":session,"id":req.id,"stepKey":"texture-repair","choice":"keep",
        "status":"pending-review","workflowRevision":next.revision,"completed":next.completed,
        "textureBaseSha256":exact,"modelSha256":saved.model.sha256,
        "auditSha256":saved.report.sha256,"previewSha256":saved.preview.sha256,
        "approved":false,"stageAdvanced":false,"artisticQualityVerified":false,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct ReauditSavedTextureMcp {
    project_id:String,
    id:String,
    expected_revision:u64,
    step_key:TextureAuditStep,
    choice:String,
    expected_texture_model_sha256:String,
    expected_texture_audit_sha256:String,
    expected_preview_sha256:String,
    expected_map_sha256:String,
}

pub(crate) fn reaudit_saved_texture_mcp(root:&Path,project:&str,req:ReauditSavedTextureMcp)->R<Value>{
    let TextureAuditStep::TextureRepair=req.step_key;
    if req.project_id!=project || req.choice!="reaudit" {
        return Err("Choose the exact project and saved Texture repair re-audit.".into());
    }
    let scope=super::rig::RigMcpScope::new(root,project,&req.id,req.expected_revision)?;
    let (refs,route)=scope.load()?;
    let (candidate,png,target)=route.saved_texture_reaudit_pins()
        .ok_or("Choose a saved one-map Texture repair with an exact supported history.")?;
    if candidate.model.sha256!=req.expected_texture_model_sha256
        || candidate.report.sha256!=req.expected_texture_audit_sha256
        || candidate.preview.sha256!=req.expected_preview_sha256 || png.sha256!=req.expected_map_sha256 {
        return Err("The saved texture model, audit, preview or PNG changed.".into());
    }
    let rig=route.returned_rig().ok_or("Missing exact input rig.")?;
    let (base,base_preview)=route.texture_base().ok_or("Missing exact original texture model.")?;
    let chain=route.texture_reaudit_chain().ok_or("The saved Texture predecessor changed.")?;
    let folder=root.join("characters").join(&req.id);
    route.verify_texture(&folder)?;
    let mut stamps=vec![(&rig.proof,scope.verify(&rig.proof,std::io::sink(),"saved original rig audit")?)];
    let (mut source,mut before)=(base,base_preview);
    for step in &chain {
        if step.parent!=source.sha256 || &step.before_preview!=before || step.report.bytes>2*1024*1024 {
            return Err("A saved Texture audit no longer matches the verified predecessor.".into());
        }
        let mut bytes=Vec::new();
        stamps.push((&step.report,scope.verify(&step.report,&mut bytes,"saved Texture audit")?));
        let stored:Value=serde_json::from_slice(&bytes).map_err(|_|"Invalid saved Texture audit.")?;
        let expected_choice=if step.target.is_some(){"replaced"}else{"keep"};
        let map_hash=step.png.as_ref().map(|a|a.sha256.as_str());
        if stored["inputRigSha256"]!=rig.model.sha256 || stored["inputRigAuditSha256"]!=rig.proof.sha256
            || stored["beforePreviewSha256"]!=before.sha256 || stored.get("acceptedWorkbenchSha256").is_some()
            || stored["choice"]!=expected_choice || stored["selected"]!=json!(step.target)
            || stored["mapSha256"]!=json!(map_hash) {
            return Err("The saved Texture audit does not bind the exact input, repair and map.".into());
        }
        for artifact in [before,&step.preview] {
            stamps.push((artifact,scope.verify(artifact,std::io::sink(),"saved Texture lineage")?));
        }
        let temp=tempfile::Builder::new().prefix("af-texture-reaudit-").tempdir().map_err(err)?;
        let work=temp.path().canonicalize().map_err(err)?;
        setup_polish(&work)?;
        let source_blend=work.join("source.blend");
        let (output,png_copy)=if step.target.is_some(){
            (work.join("existing-repair.blend"),Some(work.join("existing-map.png")))
        }else{(source_blend.clone(),None)};
        let mut inputs=vec![(source,&source_blend)];
        if let Some(path)=&png_copy {
            inputs.push((&step.model,&output));
            inputs.push((step.png.as_ref().ok_or("The saved map is missing.")?,path));
        }
        for (artifact,path) in inputs {
            let mut file=fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(err)?;
            stamps.push((artifact,scope.verify(artifact,&mut file,"exact Texture repair input")?));
            file.sync_all().map_err(err)?;
        }
        let preview=work.join("outputs").join("texture-reaudit.glb");
        let mut request=json!({"input":source_blend,"inputHash":source.sha256,"output":output,
            "outputHash":step.model.sha256,"preview":preview});
        if let Some(path)=png_copy {
            request["target"]=json!(step.target);
            request["png"]=json!(path);
            request["pngHash"]=json!(map_hash);
        }
        let fresh=polish_request(&work,"stage14_texture.py","audit",&request)
            .map_err(|_|"Blender could not independently re-audit an exact saved Texture repair.")?;
        if !texture_audit_ok(&fresh,rig.triangles,rig.bones)
            || !fresh.as_object().is_some_and(|fields|fields.iter().all(|(key,value)|
                key=="blenderVersion" || stored.get(key)==Some(value))) {
            return Err("Fresh Texture repair evidence differs from the saved audit.".into());
        }
        let (_,scene)=checked_preview(preview,&fresh,rig.triangles,rig.bones)?;
        if !step.preview.matches(&scene.bytes) {
            return Err("The fresh preview is not byte-identical to the registered Texture repair preview.".into());
        }
        source=&step.model;
        before=&step.preview;
    }
    route.verify_texture(&folder)?;
    scope.recheck(&refs,&route,&stamps)?;
    Ok(json!({"projectId":project,"id":req.id,"stepKey":"texture-repair","choice":"reaudit",
        "workflowRevision":route.revision,"modelSha256":candidate.model.sha256,"auditSha256":candidate.report.sha256,
        "previewSha256":candidate.preview.sha256,"mapSha256":png.sha256,"channel":target.channel,
        "verifiedAuditSteps":chain.len(),"blenderRan":true,"restPreviewMatches":true,"geometryUvAndRigPreserved":true,
        "otherMaterialGraphsPreserved":true,"projectFilesChanged":false,"approved":false,
        "stageAdvanced":false,"artisticQualityVerified":false,"deformationQualityVerified":false}))
}

impl Route {
    fn texture_reaudit_chain(&self)->Option<Vec<&TextureCandidate>> {
        if self.completed!=13 || self.accepted_character_correction().is_some()
            || self.pending_character_correction().is_some() {return None;}
        let (base,before)=self.texture_base()?;
        let history=&self.polish.versions;
        let mut index=self.polish.current?;
        let mut chain=Vec::new();
        loop {
            let c=history.get(index)?;
            if c.origin!=base.sha256 || chain.len()>=3 {return None;}
            chain.push(c);
            if c.parent==base.sha256 && &c.before_preview==before {break;}
            let mut matches=history[..index].iter().enumerate().filter(|(_,p)|
                p.origin==c.origin && p.model.sha256==c.parent && p.preview==c.before_preview);
            index=matches.next()?.0;
            if matches.next().is_some(){return None;}
        }
        chain.reverse();
        Some(chain)
    }
    pub(crate) fn saved_texture_reaudit_pins(&self)->Option<(&TextureCandidate,&Artifact,&TextureTarget)> {
        self.texture_reaudit_chain()?;
        let c=self.texture_candidate()?;
        let target=c.target.as_ref()?;
        let png=c.png.as_ref()?;
        (c.model.sha256!=c.parent).then_some((c,png,target))
    }
}

impl Route {
    pub(crate) fn texture_keep_prepare_pin(&self) -> Option<&str> {
        (self.completed == 13 && self.texture_candidate().is_none()
            && self.pending_character_correction().is_none())
            .then(|| self.texture_base().map(|(model, _)| model.sha256.as_str()))
            .flatten()
    }

    pub fn texture_targets(&self) -> Option<&[TextureTarget]> {
        self.polish
            .scan
            .as_ref()
            .map(|scan| scan.targets.as_slice())
    }
    pub fn texture_candidate(&self) -> Option<&TextureCandidate> {
        self.polish
            .current
            .and_then(|i| self.polish.versions.get(i))
    }
    pub fn texture_model(&self) -> Option<&Artifact> {
        self.texture_candidate()
            .map(|c| &c.model)
            .or_else(|| self.texture_base().map(|(a, _)| a))
    }
    pub fn texture_preview(&self) -> Option<&Artifact> {
        self.texture_candidate()
            .map(|c| &c.preview)
            .or_else(|| self.texture_base().map(|(_, a)| a))
    }
    pub(super) fn polish_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.polish
            .versions
            .iter()
            .flat_map(TextureCandidate::artifacts)
            .chain(self.polish.corrections.artifacts())
    }
    pub(super) fn reopen_polish(&mut self, phase: usize) {
        self.polish.corrections.reopen(phase);
        if phase <= 13 {
            self.polish.current = None;
            self.polish.scan = None;
        }
    }
    pub(super) fn validate_polish(&self) -> R<()> {
        let p = &self.polish;
        p.corrections.verify_state(self)?;
        if p.versions.len() > MAX_CANDIDATES
            || p.current.is_some() && self.texture_candidate().is_none()
            || self.completed < 13 && (p.scan.is_some() || p.current.is_some())
            || self.completed > 13 && p.current.is_none()
        {
            return Err("Invalid texture repair history or approval.".into());
        }
        let mut lineage = std::collections::BTreeSet::new();
        for r in &p.versions {
            if !valid_digest(&r.origin)
                || !valid_digest(&r.parent)
                || r.parent != r.origin
                    && !lineage.contains(&(r.origin.as_str(), r.parent.as_str()))
                || !artifact_shape(&r.model, "blend")
                || !r.preview.valid(Slot::Return(0))
                || !r.before_preview.valid(Slot::Return(0))
                || r.preview.triangles != r.before_preview.triangles
                || !artifact_shape(&r.report, "json")
                || r.target.is_some() != r.png.is_some()
                || r.target.as_ref().is_some_and(|x| !x.valid())
                || r.png.as_ref().is_some_and(|a| !artifact_shape(a, "png"))
                || r.target.is_none() && (r.model.sha256 != r.origin || r.parent != r.origin)
            {
                return Err("Texture candidate has invalid file or parent lineage.".into());
            }
            lineage.insert((r.origin.as_str(), r.model.sha256.as_str()));
        }
        if let Some(r) = self.texture_candidate() {
            if self.texture_base().is_none_or(|(model, preview)| {
                model.sha256 != r.origin || preview.triangles != r.preview.triangles
            }) {
                return Err("Texture candidate is not based on the current approved rig.".into());
            }
        }
        if let Some(scan) = &p.scan {
            if self.texture_model().is_none_or(|a| a.sha256 != scan.source)
                || scan.targets.len() > MAX_TARGETS
                || scan.targets.iter().any(|t| !t.valid())
                || scan
                    .targets
                    .iter()
                    .map(|t| (&t.material, &t.channel))
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    != scan.targets.len()
            {
                return Err("Texture targets do not belong to the current source model.".into());
            }
        }
        Ok(())
    }

    pub fn scan_textures(&self, dir: &Path) -> R<Self> {
        if self.completed != 13 {
            return Err("Open the Texture repair stage first.".into());
        }
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        let source = self.texture_model().ok_or("Missing approved rig.")?;
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-texture-scan-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        setup_polish(&work)?;
        let input = work.join("input.blend");
        copy_checked(&source.path(dir), &input, source)?;
        let response = polish_request(
            &work,
            "stage14_texture.py",
            "scan",
            &json!({"input":input,"inputHash":source.sha256}),
        )?;
        let targets: Vec<TextureTarget> =
            serde_json::from_value(response["targets"].clone()).map_err(err)?;
        let _lock = self.guard(dir)?;
        self.verify_character_correction(dir)?;
        check_artifact(dir, source)?;
        let mut next = self.clone();
        next.polish.scan = Some(TextureScan {
            source: source.sha256.clone(),
            targets,
        });
        next.save(dir)?;
        Ok(next)
    }
    pub fn repair_texture(&self, dir: &Path, select: Option<(usize, &Path)>) -> R<Self> {
        self.repair_texture_checked(dir, select, || self.guard(dir))
    }

    fn repair_texture_checked<G>(
        &self, dir: &Path, select: Option<(usize, &Path)>, lock_for_commit: impl FnOnce() -> R<G>,
    ) -> R<Self> {
        if self.completed != 13 {
            return Err("Open the Texture repair stage first.".into());
        }
        if self.polish.versions.len() >= MAX_CANDIDATES {
            return Err("Texture revision history is full.".into());
        }
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        let root = self.returned_rig().ok_or("Missing approved rig.")?;
        let (base, base_preview) = self.texture_base().ok_or("Missing texture audit source.")?;
        let (source, before) = if select.is_some() {
            (
                self.texture_model().unwrap(),
                self.texture_preview().unwrap(),
            )
        } else {
            (base, base_preview)
        };
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-texture-audit-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        setup_polish(&work)?;
        let input = work.join("approved-rig.blend");
        copy_checked(&source.path(dir), &input, source)?;
        let mut req = json!({"input":input,"inputHash":source.sha256});
        let mut selected = None;
        let mut candidate_output = None;
        if let Some((index, path)) = select {
            let scanned = self
                .polish
                .scan
                .as_ref()
                .filter(|s| s.source == source.sha256)
                .ok_or("Scan supported texture slots on the current candidate first.")?;
            let target = scanned
                .targets
                .get(index)
                .ok_or("Selected texture slot is not in this scan.")?;
            let (png, png_bytes) = read_png(path, target)?;
            let capture = work.join("replacement.png");
            fs::write(&capture, &png_bytes).map_err(err)?;
            let model = work.join("outputs").join("texture-candidate.blend");
            req["target"] = json!(target);
            req["png"] = json!(capture);
            req["pngHash"] = json!(png.sha256);
            req["output"] = json!(model);
            let proof = polish_request(&work, "stage14_texture.py", "apply", &req)?;
            let sha = text(&proof, "outputHash")?;
            if !valid_digest(sha) || sha == source.sha256 || proof["target"] != json!(target) {
                return Err("Texture replacement did not produce the requested candidate.".into());
            }
            candidate_output = Some(json!({"path":model,"hash":sha}));
            req["outputHash"] = json!(sha);
            selected = Some((target.clone(), png, png_bytes));
        } else {
            req["output"] = json!(input);
            req["outputHash"] = json!(source.sha256);
        }
        let preview_path = work.join("outputs").join("texture-preview.glb");
        req["preview"] = json!(preview_path);
        let audit = polish_request(&work, "stage14_texture.py", "audit", &req)?;
        if audit["outputHash"] != req["outputHash"]
            || audit["selected"] != req["target"]
            || audit["mapSha256"] != req["pngHash"]
            || !texture_audit_ok(&audit, root.triangles, root.bones)
            || audit["choice"]
                != (if selected.is_some() {
                    "replaced"
                } else {
                    "keep"
                })
        {
            return Err("Independent texture, geometry, UV and skin verification did not match the requested repair.".into());
        }
        let (preview, scene) = checked_preview(preview_path, &audit, root.triangles, root.bones)?;
        let _lock = lock_for_commit()?;
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        for a in [source, before, &root.proof] {
            check_artifact(dir, a)?;
        }
        let model = if let Some(row) = &candidate_output {
            store_output(dir, &work, row, "blend")?
        } else {
            source.clone()
        };
        let (target, png) = match selected {
            Some((target, a, bytes)) => {
                store_bytes(dir, &a, &bytes)?;
                (Some(target), Some(a))
            }
            None => (None, None),
        };
        store_bytes(dir, &preview, &scene.bytes)?;
        let mut proof = audit;
        proof["inputRigSha256"] = json!(root.model.sha256);
        proof["inputRigAuditSha256"] = json!(root.proof.sha256);
        if let Some(c) = self.accepted_character_correction() {
            proof["acceptedWorkbenchSha256"] = json!(c.model.sha256);
        }
        proof["beforePreviewSha256"] = json!(before.sha256);
        let report = store_json(dir, "texture-repair-audit.json", &proof)?;
        let mut next = self.clone();
        next.polish.scan = None;
        next.polish.current = Some(next.polish.versions.len());
        next.polish.versions.push(TextureCandidate {
            model,
            preview,
            before_preview: before.clone(),
            report,
            target,
            png,
            origin: base.sha256.clone(),
            parent: source.sha256.clone(),
        });
        next.save(dir)?;
        Ok(next)
    }
    pub(super) fn verify_texture(&self, dir: &Path) -> R<()> {
        self.verify_returned(dir)?;
        self.verify_character_correction(dir)?;
        if self.pending_character_correction().is_some() {
            return Err(
                "Review the pending character Workbench correction before continuing.".into(),
            );
        }
        let c = self
            .texture_candidate()
            .ok_or("Replace a texture or audit the approved rig before finishing this stage.")?;
        for a in c.artifacts() {
            check_artifact(dir, a)?;
        }
        Ok(())
    }
    pub fn export_texture_evidence(&self, dir: &Path, destination: &Path) -> R<PathBuf> {
        self.verify_texture(dir)?;
        let c = self.texture_candidate().unwrap();
        let target = dir_for_export(destination)?;
        let _lock = self.guard(dir)?;
        let bundle = tempfile::Builder::new()
            .prefix("Texture-Repair-")
            .tempdir_in(&target)
            .map_err(err)?;
        let mut checked = vec![];
        for (name, a) in [
            ("material-candidate.blend", &c.model),
            ("texture-repair-audit.json", &c.report),
            ("before-preview.glb", &c.before_preview),
            ("after-preview.glb", &c.preview),
        ] {
            copy_checked(&a.path(dir), &bundle.path().join(name), a)?;
            checked.push(json!({"path":name,"sha256":a.sha256,"bytes":a.bytes}));
        }
        if let Some(a) = &c.png {
            copy_checked(&a.path(dir), &bundle.path().join("replacement.png"), a)?;
            checked.push(json!({"path":"replacement.png","sha256":a.sha256,"bytes":a.bytes}));
        }
        write_json(
            &bundle.path().join("manifest.json"),
            &json!({"format":1,"files":checked,"approved":self.completed>13}),
        )?;
        sync_dir(bundle.path());
        let p = bundle.keep();
        sync_dir(&target);
        Ok(p)
    }
}

fn texture_audit_ok(audit: &Value, triangles: usize, bones: usize) -> bool {
    audit["triangles"] == triangles
        && audit["bones"] == bones
        && [
            "geometryUvAndRigPreserved",
            "otherMaterialGraphsPreserved",
            "packedPbrVerified",
            "reopened",
            "previewIsRestPose",
        ]
        .iter()
        .all(|k| audit[*k] == true)
        && audit["deformationQualityVerified"] == false
}

fn checked_preview(
    path: PathBuf,
    audit: &Value,
    triangles: usize,
    bones: usize,
) -> R<(Artifact, glb::Scene)> {
    let scene = glb::load_stream(path.clone(), marked(&path)?, None)?;
    if scene.triangles != triangles
        || scene.bones != bones
        || audit["previewHash"] != digest(&scene.bytes)
        || !scene.parts.iter().any(|p| {
            scene
                .materials
                .get(p.mat)
                .is_some_and(|m| m.albedo.is_some())
        })
    {
        return Err("The texture preview lost geometry, skin joints or embedded maps.".into());
    }
    let preview = Artifact {
        sha256: text(audit, "previewHash")?.to_owned(),
        original: "texture-preview.glb".into(),
        extension: "glb".into(),
        bytes: scene.bytes.len() as u64,
        triangles: Some(scene.triangles),
    };
    Ok((preview, scene))
}

#[test]
#[ignore="requires exact registered Base Color repair on native portable fixture and reviewed Blender"]
fn exact_saved_base_color_reaudit_keeps_entire_project_unchanged(){
    check_saved_texture_reaudit("AETHERFLOW_QA_TEXTURE_REAUDIT_BACKUP","base-color",1);
}

#[test]
#[ignore="requires genuine chained Keep, Base Color and tangent Normal candidate in Blender"]
fn exact_saved_normal_reaudit_reopens_every_native_predecessor_read_only(){
    check_saved_texture_reaudit("AETHERFLOW_QA_NORMAL_REAUDIT_BACKUP","normal",3);
}

#[cfg(test)]
fn check_saved_texture_reaudit(env:&str,channel:&str,steps:usize){
    use std::{io::Write,process::{Command,Stdio}};
    let fixture=PathBuf::from(std::env::var_os(env).unwrap());
    let bin=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").unwrap();
    let scratch=tempfile::tempdir().unwrap();
    let project=crate::projects::Library::at(scratch.path().join("projects")).restore(&fixture).unwrap();
    let cat=crate::characters::Catalog::open(&project.root).unwrap();
    let card=cat.selected().or_else(||cat.entries.first()).unwrap();
    let folder=card.path(&project.root);
    let route=Route::open(&folder).unwrap();
    let (repair,png,target)=route.saved_texture_reaudit_pins().unwrap();
    assert_eq!(target.channel,channel);
    let chain=route.texture_reaudit_chain().unwrap();
    assert_eq!(chain.len(),steps);
    assert_ne!(repair.origin,repair.model.sha256);
    if channel=="normal" {
        assert_eq!(target.color_space,"Non-Color");
        assert!(chain[0].target.is_none());
        assert_eq!(chain[1].target.as_ref().unwrap().channel,"base-color");
    }
    let capture=|| {
        fn walk(root:&Path,here:&Path,seen:&mut std::collections::BTreeMap<PathBuf,String>) {
            for f in fs::read_dir(here).unwrap() {
                let f=f.unwrap().path();
                if f.is_dir(){walk(root,&f,seen)}
                else {seen.insert(f.strip_prefix(root).unwrap().to_owned(),digest(&fs::read(&f).unwrap()));}
            }
        }
        let mut seen=std::collections::BTreeMap::new();
        walk(&project.root,&project.root,&mut seen);
        seen
    };
    let request=json!({"projectId":project.info.id,"id":card.id,"expectedRevision":route.revision,
        "stepKey":"texture-repair","choice":"reaudit","expectedTextureModelSha256":repair.model.sha256,
        "expectedTextureAuditSha256":repair.report.sha256,"expectedPreviewSha256":repair.preview.sha256,
        "expectedMapSha256":png.sha256});
    let run=|args:Vec<Value>| {
        let mut child=Command::new(&bin).arg("--project-mcp").arg(&project.root)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut stdin=child.stdin.take().unwrap();
        writeln!(stdin,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        writeln!(stdin,"{}",json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        for (i,params) in args.into_iter().enumerate(){
            writeln!(stdin,"{}",json!({"jsonrpc":"2.0","id":i+2,"method":"tools/call","params":params})).unwrap();
        }
        drop(stdin);
        let result=child.wait_with_output().unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().lines().skip(1).map(|line|{
            let out:Value=serde_json::from_str(line).unwrap();
            serde_json::from_str::<Value>(out["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        }).collect::<Vec<_>>()
    };
    let validate=|arguments:Value| json!({"name":"guided_validate","arguments":arguments});
    let mut stale=request.clone(); stale["expectedRevision"]=json!(route.revision+1);
    let mut wrong=request.clone(); wrong["expectedMapSha256"]=json!(repair.model.sha256);
    let original=capture();
    let out=run(vec![json!({"name":"guided_workflow_get","arguments":{"id":card.id}}),
        validate(stale),validate(wrong),validate(request.clone())]);
    assert_eq!(out[0]["data"]["savedTextureReaudit"]["arguments"],request);
    assert_eq!(out[1]["ok"],false);
    assert_eq!(out[2]["ok"],false);
    assert_eq!(out[3]["ok"],true,"{:?}",out[3]);
    for key in ["blenderRan","restPreviewMatches","otherMaterialGraphsPreserved","geometryUvAndRigPreserved"] {
        assert_eq!(out[3]["data"][key],true);
    }
    assert_eq!(out[3]["data"]["verifiedAuditSteps"],steps);
    assert_eq!(out[3]["data"]["channel"],channel);
    assert_eq!(capture(),original);
    let mut failures=vec![png,&repair.preview];
    if channel=="normal" {
        failures.extend([chain[1].png.as_ref().unwrap(),&chain[0].report]);
    }
    for artifact in failures {
        let path=artifact.path(&folder);
        let bytes=fs::read(&path).unwrap();
        let mut tampered=bytes.clone(); tampered[12]^=1;
        fs::write(&path,&tampered).unwrap();
        let damaged=capture();
        assert_eq!(run(vec![validate(request.clone())])[0]["ok"],false);
        assert_eq!(capture(),damaged);
        fs::write(&path,&bytes).unwrap();
    }
    assert_eq!(capture(),original);
    fs::remove_file(repair.preview.path(&folder)).unwrap();
    let missing=capture();
    assert_eq!(run(vec![validate(request)])[0]["ok"],false);
    assert_eq!(capture(),missing);
}
