//! Mesh-only derivative for manual rigging; a verified handoff never pretends
//! that Tripo has built or returned a skeleton.
use super::{groups::*, *};
use serde_json::{Value, json};
use std::time::Duration;
mod returned;

const VERIFY: &str = include_str!("stage11_verify.py");
const FINGERPRINT: &str = include_str!(
    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/preservation_fingerprint.py"
);
const MAX_RIG_REVISIONS: usize = 12;
const POSITION_TOLERANCE: f64 = 0.000025;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RigState {
    sources: Vec<RigSource>,
    handoffs: Vec<RigHandoff>,
    source: Option<usize>,
    handoff: Option<usize>,
    #[serde(default)]
    returned: returned::ReturnedState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigSource {
    pub mesh: Artifact,
    pub baseline: Artifact,
    pub geometry: Artifact,
    pub surface: Artifact,
    pub triangles: usize,
    pub groups: usize,
    fit: String,
    fit_report: String,
    partition: String,
}
impl RigSource {
    fn artifacts(&self) -> impl Iterator<Item = &Artifact> {
        [&self.mesh, &self.baseline, &self.geometry, &self.surface].into_iter()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigHandoff {
    source: usize,
    pub receipt: Artifact,
}

fn validated_counts(
    proof: &Value,
    source: &str,
    baseline: &str,
    mesh: &str,
    run: &GroupRun,
    triangles: usize,
) -> R<()> {
    if proof["schemaVersion"] != 1
        || proof["autoexec"] != "disabled"
        || proof["sourceHash"] != source
        || proof["baselineHash"] != baseline
        || proof["fbxHash"] != mesh
        || proof["triangles"] != triangles
        || triangles == 0
        || !proof["blenderVersion"]
            .as_str()
            .and_then(|v| v.split_whitespace().next())
            .is_some_and(ok_version)
        || ![
            "reopenedFbx",
            "staticMeshOnly",
            "baselineSurfacesPreserved",
            "fbxGeometryPreserved",
            "meshMaterialsAndAnimationAbsent",
        ]
        .iter()
        .all(|k| proof[*k] == true)
        || proof["tolerance"] != json!(POSITION_TOLERANCE)
        || !proof["maxPositionError"]
            .as_f64()
            .is_some_and(|v| (0.0..=POSITION_TOLERANCE).contains(&v))
    {
        return Err("Independently reopened rig FBX or its baseline did not verify.".into());
    }
    let groups = rows(proof, "groups")?;
    let expected = run
        .groups
        .iter()
        .map(|g| format!("Atelier_{}", g.id))
        .collect::<std::collections::BTreeSet<_>>();
    let mut group_names = std::collections::BTreeSet::new();
    let mut count = 0usize;
    for row in groups {
        if !group_names.insert(text(row, "name")?.to_owned())
            || !["geometrySha256", "surfaceSha256"]
                .iter()
                .all(|k| row[*k].as_str().is_some_and(valid_digest))
            || !["baselineMaxError", "fbxMaxError"].iter().all(|k| {
                row[*k]
                    .as_f64()
                    .is_some_and(|v| (0.0..=POSITION_TOLERANCE).contains(&v))
            })
        {
            return Err("Malformed rig-source mesh correspondence proof.".into());
        }
        let tris = row["triangles"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("Missing source triangle counts.")?;
        if row["fbxMatchedTriangles"] != tris
            || row["vertices"].as_u64().unwrap_or(0) < 3
            || row["fbxVertices"].as_u64().unwrap_or(0) < 3
            || row["uvLayers"].as_array().is_none()
        {
            return Err("A rig source group did not completely round-trip.".into());
        }
        count = count
            .checked_add(usize::try_from(tris).map_err(err)?)
            .ok_or("Triangle count overflow.")?;
    }
    if expected != group_names || count != triangles {
        return Err("Rig-source proof does not cover every approved mesh.".into());
    }
    Ok(())
}

impl Route {
    pub fn rig_source(&self) -> Option<&RigSource> {
        self.rig.source.and_then(|i| self.rig.sources.get(i))
    }
    pub fn rig_handoff_receipt(&self) -> Option<&Artifact> {
        self.rig
            .handoff
            .and_then(|i| self.rig.handoffs.get(i))
            .map(|r| &r.receipt)
    }
    pub(super) fn rig_artifacts(&self) -> impl Iterator<Item = &Artifact> {
        self.rig
            .sources
            .iter()
            .flat_map(RigSource::artifacts)
            .chain(self.rig.handoffs.iter().map(|h| &h.receipt))
            .chain(self.returned_artifacts())
    }
    pub(super) fn reopen_rig(&mut self, phase: usize) {
        self.reopen_returned(phase);
        if phase <= 10 {
            self.rig.source = None;
        }
        if phase <= 11 {
            self.rig.handoff = None;
        }
    }
    pub(super) fn validate_rig(&self) -> R<()> {
        let r = &self.rig;
        if r.sources.len() > MAX_RIG_REVISIONS
            || r.handoffs.len() > MAX_RIG_REVISIONS
            || r.source.is_some() && self.rig_source().is_none()
            || r.handoff.is_some() && self.rig_handoff_receipt().is_none()
            || (self.completed > 10) != r.source.is_some()
            || (self.completed > 11) != r.handoff.is_some()
        {
            return Err("Invalid rig-source history or stage approval.".into());
        }
        for s in &r.sources {
            if !artifact_shape(&s.mesh, "fbx")
                || !artifact_shape(&s.baseline, "blend")
                || !artifact_shape(&s.geometry, "json")
                || !artifact_shape(&s.surface, "json")
                || ![&s.fit, &s.fit_report, &s.partition]
                    .into_iter()
                    .all(|h| valid_digest(h))
                || s.triangles == 0
                || !(1..=48).contains(&s.groups)
            {
                return Err("Malformed saved rig source.".into());
            }
        }
        if let Some(s) = self.rig_source() {
            if !self.fitted().is_some_and(|f| {
                f.model.sha256 == s.fit
                    && f.proof.sha256 == s.fit_report
                    && f.preview.triangles == Some(s.triangles)
            }) || !self
                .group_run()
                .is_some_and(|g| g.manifest.sha256 == s.partition && g.groups.len() == s.groups)
            {
                return Err("Rig source does not belong to the approved fitted assembly.".into());
            }
        }
        for h in &r.handoffs {
            if r.sources.get(h.source).is_none() || !artifact_shape(&h.receipt, "json") {
                return Err("Malformed rig handoff receipt.".into());
            }
        }
        if let Some(i) = r.handoff
            && Some(r.handoffs[i].source) != r.source
        {
            return Err("Rig handoff does not match the current FBX export.".into());
        }
        self.validate_returned()
    }

    pub fn prepare_rig_source(&self, dir: &Path) -> R<Self> {
        if self.completed != 10 {
            return Err("Approve the fitted assembly before generating the mesh-only FBX.".into());
        }
        if self.rig.sources.len() >= MAX_RIG_REVISIONS {
            return Err("Rig-source history is full.".into());
        }
        self.verify_fitted(dir)?;
        let fit = self
            .fitted()
            .ok_or("Missing the approved fitted assembly.")?;
        let groups = self
            .group_run()
            .ok_or("Missing the associated partition.")?;
        let triangles = fit
            .preview
            .triangles
            .ok_or("Missing fitted triangle count.")?;
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-rig-source-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        let input = work.join("approved-fit.blend");
        copy_checked(&fit.model.path(dir), &input, &fit.model)?;
        let req = json!({"mode":"rig-source","inputs":[{"path":input,"hash":fit.model.sha256,"source":"fitted"}],
            "outputDirectory":work.join("outputs"),"report":work.join("report.json")});
        let report = blender_report(
            &work,
            &req,
            "rig-source",
            &[("fitted", fit.model.sha256.clone())],
        )?;
        let list = rows(&report, "outputs")?;
        if list.len() != 3 || report["triangulatedDerivative"] != true {
            return Err("Rig source output did not include its verified local baseline.".into());
        }
        let output = |role: &str| -> R<&Value> {
            let exact = list
                .iter()
                .filter(|row| row["role"] == role)
                .collect::<Vec<_>>();
            if exact.len() != 1 {
                return Err(format!("Missing or duplicated output: {role}"));
            }
            Ok(exact[0])
        };
        let mesh = output("rig-source")?;
        let baseline = output("rig-baseline")?;
        let surface = output("surface-baseline")?;
        if report["baselineHash"] != baseline["hash"] {
            return Err("Rig baseline receipt does not match baseline bytes.".into());
        }
        for (row, ext) in [(mesh, "fbx"), (baseline, "blend"), (surface, "json")] {
            let path = PathBuf::from(text(row, "path")?);
            if path.canonicalize().map_err(err)?.parent() != Some(work.join("outputs").as_path())
                || path.extension().is_none_or(|e| e != ext)
                || marked(&path)?.metadata().map_err(err)?.len() > MAX_MODEL
                || !valid_digest(text(row, "hash")?)
            {
                return Err("Rig source output path or metadata failed verification.".into());
            }
        }
        let proof_path = work.join("rig-verification.json");
        let wanted = groups.groups.iter().map(|g| &g.id).collect::<Vec<_>>();
        let verify = json!({"source":input,"baseline":baseline["path"],"fbx":mesh["path"],"report":proof_path,
            "hashes":{"source":fit.model.sha256,"baseline":baseline["hash"],"fbx":mesh["hash"]},"groups":wanted});
        write_json(&work.join("verify-request.json"), &verify)?;
        fs::write(work.join("stage11_verify.py"), VERIFY).map_err(err)?;
        fs::write(work.join("preservation_fingerprint.py"), FINGERPRINT).map_err(err)?;
        let args = [
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--threads",
            "1",
            "--python-exit-code",
            "2",
            "--python",
            "stage11_verify.py",
            "--",
            "verify-request.json",
        ]
        .map(std::ffi::OsStr::new);
        let status = run_blender(&work, &args, "rig-verify.log", Duration::from_secs(300));
        let proof = match json_read(&proof_path, 2 * 1024 * 1024) {
            Ok(p) => p,
            Err(e) => {
                status?;
                return Err(format!("Rig FBX reopen did not return verification: {e}"));
            }
        };
        if let Some(e) = proof["error"].as_str() {
            return Err(format!("Rig export rejected: {e}"));
        }
        status?;
        validated_counts(
            &proof,
            &fit.model.sha256,
            text(baseline, "hash")?,
            text(mesh, "hash")?,
            groups,
            triangles,
        )?;
        let snapshot = json_read(Path::new(text(surface, "path")?), 2 * 1024 * 1024)?;
        if snapshot["schemaVersion"] != 1
            || snapshot["triangulatedDerivative"] != true
            || snapshot["sourceHash"] != fit.model.sha256
            || snapshot["baselineHash"] != baseline["hash"]
        {
            return Err("Surface baseline is not tied to this approved fit.".into());
        }
        let _lock = self.guard(dir)?;
        check_artifact(dir, &fit.model)?;
        check_artifact(dir, &fit.proof)?;
        let mesh = store_output(dir, &work, mesh, "fbx")?;
        let baseline = store_output(dir, &work, baseline, "blend")?;
        let surface = store_output(dir, &work, surface, "json")?;
        let mut proof = proof;
        proof["fitReportHash"] = json!(fit.proof.sha256);
        proof["partitionHash"] = json!(groups.manifest.sha256);
        proof["surfaceBaselineHash"] = json!(surface.sha256);
        let geometry = store_json(dir, "geometry-baseline.json", &proof)?;
        let new = RigSource {
            mesh,
            baseline,
            geometry,
            surface,
            triangles,
            groups: groups.groups.len(),
            fit: fit.model.sha256.clone(),
            fit_report: fit.proof.sha256.clone(),
            partition: groups.manifest.sha256.clone(),
        };
        let mut next = self.clone();
        next.rig.source = Some(next.rig.sources.len());
        next.rig.sources.push(new);
        next.completed += 1;
        next.save(dir)?;
        Ok(next)
    }

    pub(super) fn rig_handoff(&self, dir: &Path, destination: &Path) -> R<(Self, PathBuf)> {
        if self.completed != 11 {
            return Err("Open the manual rig handoff stage.".into());
        }
        if self.rig.handoffs.len() >= MAX_RIG_REVISIONS {
            return Err("Rig handoff history is full.".into());
        }
        let source = self.rig_source().ok_or("No verified rig-source FBX.")?;
        let fit = self.fitted().ok_or("Missing the approved fitted model.")?;
        let target = dir_for_export(destination)?;
        let _lock = self.guard(dir)?;
        for a in source.artifacts().chain([&fit.model, &fit.proof]) {
            check_artifact(dir, a)?;
        }
        let package = tempfile::Builder::new()
            .prefix("Tripo-Rig-")
            .tempdir_in(&target)
            .map_err(err)?;
        let file_name = "rig-source.fbx";
        copy_checked(
            &source.mesh.path(dir),
            &package.path().join(file_name),
            &source.mesh,
        )?;
        let receipt = json!({"format":1,"step":"rig-manual","submitted":false,"remoteRigVerified":false,
          "upload":{"path":file_name,"sha256":source.mesh.sha256,"bytes":source.mesh.bytes},
          "fittedModelSha256":source.fit,"fitReportSha256":source.fit_report,
          "rigBaselineSha256":source.baseline.sha256,"surfaceBaselineSha256":source.surface.sha256,
          "geometryBaselineSha256":source.geometry.sha256,"partitionSha256":source.partition,
          "triangles":source.triangles,"groups":source.groups});
        let manifest = store_json(dir, "rig-studio-handoff.json", &receipt)?;
        copy_checked(
            &manifest.path(dir),
            &package.path().join("handoff.json"),
            &manifest,
        )?;
        let mut readme = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(package.path().join("README.txt"))
            .map_err(err)?;
        readme.write_all(b"Upload only rig-source.fbx to Tripo Studio for manual rigging.\nDo not remesh or substitute the original source. Keep handoff.json locally with the exported rig.\nCreating this folder does not submit a job or verify a returned rig.\n").map_err(err)?;
        readme.sync_all().map_err(err)?;
        sync_dir(package.path());
        let mut next = self.clone();
        let handoff = RigHandoff {
            source: next.rig.source.unwrap(),
            receipt: manifest,
        };
        next.rig.handoff = Some(next.rig.handoffs.len());
        next.rig.handoffs.push(handoff);
        next.completed += 1;
        next.save(dir)?;
        let path = package.keep();
        sync_dir(&target);
        Ok((next, path))
    }
}
