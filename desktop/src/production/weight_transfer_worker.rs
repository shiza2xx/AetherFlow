//! Blender worker for exact scoped weight changes. A Route guard owns registration.
use super::*;
use super::groups::{copy_checked,json_read,run_blender,write_json};
use super::polish::{polish_request,setup_polish};
use serde_json::{Value,json};
use std::{ffi::OsStr, path::PathBuf,time::Duration};

pub(crate) mod contract;

const TRANSFER_PY: &str = include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/transfer_weights_barycentric.py");
const AUDIT_PY: &str = include_str!("stage15-transfer-audit.py");
const STAGE15: &str = include_str!("stage15_weights.py");

/// Owns only disposable outputs; never registers a new artifact before
/// Rust has reread the same route and exact accepted source authorization.
pub(super) struct DraftTransfer {
    pub temp: tempfile::TempDir,
    pub work: PathBuf,
    pub model: PathBuf,
    pub preview: PathBuf,
    pub audit: serde_json::Value,
}

pub(super) fn scoped_worker(
    dir:&Path,
    target:&Artifact,
    donor:&Artifact,
    req:&contract::Request,
)->R<DraftTransfer> {
    let shape=contract::validate(req).map_err(str::to_owned)?;
    if target.extension!="blend" || donor.extension!="blend"
        || target.sha256!=req.target_sha || donor.sha256!=req.donor_sha {
        return Err("Select the two exact native Character BLEND artifacts.".into());
    }
    let temp=tempfile::Builder::new().prefix("af-weight-transfer-").tempdir().map_err(err)?;
    let work=temp.path().canonicalize().map_err(err)?;
    setup_polish(&work)?;
    fs::write(work.join("trusted-transfer.py"),TRANSFER_PY).map_err(err)?;
    fs::write(work.join("stage15-transfer-audit.py"),AUDIT_PY).map_err(err)?;
    fs::write(work.join("stage15_weights.py"),STAGE15).map_err(err)?;
    let source=work.join("target.blend");
    let donor_copy=work.join("donor.blend");
    let output=work.join("outputs").join("candidate.blend");
    let preview=work.join("outputs").join("rest-preview.glb");
    let report=work.join("outputs").join("transfer-report.json");
    copy_checked(&target.path(dir),&source,target)?;
    copy_checked(&donor.path(dir),&donor_copy,donor)?;
    let mut row=json!({"target":source,"inputHash":target.sha256,"targetHash":target.sha256,
        "donor":donor_copy,"donorHash":donor.sha256,"targetObject":req.target_object,
        "donorObject":req.donor_object,"expectedVertexCount":req.target_vertex_count,
        "expectedTopologyFingerprint":req.topology_sha,"groups":shape.groups,
        "vertices":shape.selected.keys().collect::<Vec<_>>(),
        "regions":shape.selected,"maxDistance":req.maximum_distance,"output":output,"report":report});
    write_json(&work.join("explicit-transfer.json"),&row)?;
    let args=["--background","--factory-startup","--disable-autoexec","--threads","1",
        "--python-exit-code","2","--python","trusted-transfer.py","--","explicit-transfer.json"].map(OsStr::new);
    run_blender(&work,&args,"transfer.log",Duration::from_secs(300))
        .map_err(|_|"Blender refused the scoped transfer. Check the exact topology, selected groups and maximum distance.".to_owned())?;
    let evidence:contract::Report=serde_json::from_value(json_read(&report,2*1024*1024)?).map_err(err)?;
    let stream=marked(&output)?;
    let size=stream.metadata().map_err(err)?.len();
    if size==0 || size>512*1024*1024 {
        return Err("The proposed Blender candidate exceeds the staged file limit.".into());
    }
    let (_,sha)=crate::projects::stream(stream,std::io::sink(),size)?;
    contract::verify_report(req,&shape,&evidence,&sha).map_err(str::to_owned)?;
    row["candidateHash"]=json!(sha);
    row["preview"]=json!(preview);
    row["expectedRows"]=json!(evidence.affected_vertices);
    let audit=polish_request(&work,"stage15-transfer-audit.py","transfer-audit",&row)?;
    if audit["outputHash"]!=sha || audit["donorHash"]!=donor.sha256
        || audit["exactWeightRowsVerified"]!=true || audit["untouchedRowsPreserved"]!=true
        || audit["nonWeightStatePreserved"]!=true || audit["reopened"]!=true
        || audit["previewIsRestPose"]!=true || audit["deformationQualityVerified"]!=false {
        return Err("Independent reopened weight transfer evidence did not match.".into());
    }
    let scene=glb::load_stream(preview.clone(),marked(&preview)?,None)?;
    if audit["previewHash"]!=digest(&scene.bytes)
        || audit["bones"]!=scene.bones || audit["triangles"]!=scene.triangles
    {
        return Err("The reopened rest-pose GLB did not match the transfer evidence.".into());
    }
    Ok(DraftTransfer {temp,work,model:output,preview,audit})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "independent exact Blender 5.3 donor and target fixture"]
    fn scoped_weight_transfer_worker_audits_only_the_known_selected_rows() {
        let seed=PathBuf::from(std::env::var_os("AETHERFLOW_TRANSFER_FIXTURE").unwrap());
        let cfg:Value=serde_json::from_slice(&fs::read(seed.join("request.json")).unwrap()).unwrap();
        let temp=tempfile::tempdir().unwrap();
        let dir=temp.path();
        fs::create_dir(dir.join(FILES)).unwrap();
        let copy=|name:&str|{
            let bytes=fs::read(seed.join(name)).unwrap();
            let a=Artifact{sha256:digest(&bytes),original:name.into(),extension:"blend".into(),bytes:bytes.len() as u64,triangles:None};
            fs::write(a.path(dir),&bytes).unwrap();a
        };
        let target=copy("target.blend");let donor=copy("donor.blend");
        let request=|distance:f64|serde_json::from_value::<contract::Request>(json!({
            "projectId":"project-fixture","characterId":"character-fixture","expectedRevision":14,
            "targetSha":target.sha256,"donorSha":donor.sha256,"targetObject":"Coat","donorObject":"Donor",
            "targetVertexCount":3,"topologySha":cfg["expectedTopologyFingerprint"],
            "groups":[{"donorGroup":"A","targetGroup":"A"},{"donorGroup":"B","targetGroup":"B"}],
            "selection":[{"vertex":0,"allowGroups":["A","B"]}],"maximumDistance":distance
        })).unwrap();
        let candidate=scoped_worker(dir,&target,&donor,&request(0.1)).unwrap();
        assert!(candidate.model.starts_with(candidate.work.join("outputs")));
        assert!(candidate.preview.is_file());
        assert!(candidate.temp.path().is_dir());
        assert_eq!(candidate.audit["changedVertices"],1);
        assert_eq!(candidate.audit["afterMax"],2);
        assert_eq!(candidate.audit["deformationQualityVerified"],false);
        assert!(scoped_worker(dir,&target,&donor,&request(0.001)).is_err());
        assert_eq!(digest(&fs::read(target.path(dir)).unwrap()),target.sha256);
        assert_eq!(digest(&fs::read(donor.path(dir)).unwrap()),donor.sha256);
        assert_eq!(fs::read_dir(dir.join(FILES)).unwrap().count(),2);
    }
}
