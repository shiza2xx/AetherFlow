//! Trusted Blender local edit. Only the Character Route can register a candidate.
use super::{groups::*, polish::{polish_request, setup_polish}, *};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const APPLY_AUDIT: &str = include_str!("stage15-local-row-edit.py");
const ORIGINAL_AUDIT: &str = include_str!("stage15_weights.py");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    pub(super) project_id: String,
    pub(super) character_id: String,
    pub(super) expected_revision: u64,
    pub(super) target_sha: String,
    object: String,
    target_vertex_count: u32,
    topology_sha: String,
    allowed_groups: Vec<String>,
    rows: Vec<Row>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Row {
    vertex: u32,
    weights: BTreeMap<String, f64>,
}

fn label(s: &str) -> bool {
    !s.is_empty() && s.len() <= 160 && s.trim() == s && !s.chars().any(char::is_control)
}

impl Request {
    pub(super) fn validate(&self) -> R<()> {
        let allowed: BTreeSet<_> = self.allowed_groups.iter().collect();
        if !valid_digest(&self.target_sha)
            || !valid_digest(&self.topology_sha)
            || !label(&self.object)
            || !(1..=2_000_000).contains(&self.target_vertex_count)
            || !(1..=128).contains(&allowed.len())
            || allowed.len()!=self.allowed_groups.len()
            || allowed.iter().any(|s| !label(s))
            || !(1..=512).contains(&self.rows.len())
        {
            return Err("Use exact topology, a named mesh, explicit group boundaries and selected rows.".into());
        }
        let mut indices = BTreeSet::new();
        for row in &self.rows {
            if row.vertex >= self.target_vertex_count
                || !indices.insert(row.vertex)
                || !(1..=4).contains(&row.weights.len())
                || row.weights.iter().any(|(k,v)| !allowed.contains(k) || !v.is_finite() || *v<=0. || *v>1.)
            {
                return Err("Each selected vertex needs one unique row with 1–4 finite positive scoped weights.".into());
            }
        }
        Ok(())
    }
}

pub(super) struct Proof {
    pub(super) _temp: tempfile::TempDir,
    pub(super) work: PathBuf,
    pub(super) model: PathBuf,
    pub(super) preview: PathBuf,
    pub(super) audit: Value,
}

pub(super) fn run(dir: &Path, target: &Artifact, request: &Request) -> R<Proof> {
    request.validate()?;
    if target.extension!="blend" || target.sha256!=request.target_sha {
        return Err("Select the exact approved texture BLEND.".into());
    }
    let temp=tempfile::Builder::new().prefix("af-weight-rows-").tempdir().map_err(err)?;
    let work=temp.path().canonicalize().map_err(err)?;
    setup_polish(&work)?;
    fs::write(work.join("stage15_weights.py"),ORIGINAL_AUDIT).map_err(err)?;
    let script="stage15-local-row-edit.py";
    fs::write(work.join(script),APPLY_AUDIT).map_err(err)?;
    let input=work.join("target.blend");
    let model=work.join("outputs").join("candidate.blend");
    let preview=work.join("outputs").join("rest-preview.glb");
    copy_checked(&target.path(dir),&input,target)?;
    let mut value=json!({"input":input,"inputHash":target.sha256,"output":model,
        "object":request.object,"targetVertexCount":request.target_vertex_count,
        "topologySha":request.topology_sha,"allowedGroups":request.allowed_groups,"rows":request.rows});
    let result=polish_request(&work,script,"local-edit-apply",&value)
        .map_err(|_|"Blender refused the explicit rows. Check the exact topology and allowed groups.".to_owned())?;
    let output=text(&result,"outputHash")?;
    let stream=marked(&model)?;
    let bytes=stream.metadata().map_err(err)?.len();
    if bytes==0 || bytes>512*1024*1024 || !valid_digest(output) || output==target.sha256
        || result["sourceHash"]!=target.sha256 {
        return Err("Blender did not produce a distinct exact bounded weight candidate.".into());
    }
    let (_,digest)=crate::projects::stream(stream,std::io::sink(),bytes)?;
    if digest!=output { return Err("Candidate weight hash did not match its bytes.".into()); }
    value["outputHash"]=json!(output);
    value["preview"]=json!(preview);
    let audit=polish_request(&work,script,"local-edit-audit",&value)?;
    if audit["sourceHash"]!=target.sha256 || audit["outputHash"]!=output
        || audit["changedVertices"]!=result["changedVertices"]
        || audit["exactWeightRowsVerified"]!=true || audit["untouchedRowsPreserved"]!=true
        || audit["nonWeightStatePreserved"]!=true || audit["reopened"]!=true
        || audit["previewIsRestPose"]!=true || audit["deformationQualityVerified"]!=false {
        return Err("Independent reopened local weight evidence did not match.".into());
    }
    Ok(Proof{_temp:temp,work,model,preview,audit})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_row_contract_refuses_out_of_scope_indices_groups_and_shapes() {
        let exact=json!({"projectId":"project-bound","characterId":"character-bound","expectedRevision":14,
            "targetSha":"a".repeat(64),"object":"Head","targetVertexCount":10,"topologySha":"b".repeat(64),
            "allowedGroups":["Spine","Head"],"rows":[{"vertex":0,"weights":{"Head":0.6,"Spine":0.4}}]});
        let verify=|v|serde_json::from_value::<Request>(v).and_then(|r|
            r.validate().map_err(serde::de::Error::custom));
        assert!(verify(exact.clone()).is_ok());
        for (k,v) in [
            ("object",json!("head\n")),
            ("allowedGroups",json!(["Head","Head"])),
            ("rows",json!([{"vertex":10,"weights":{"Head":1}}])),
            ("rows",json!([{"vertex":1,"weights":{"Foreign":1}}])),
            ("rows",json!([{"vertex":1,"weights":{"Head":0}}])),
            ("rows",json!([{"vertex":1,"weights":{"Head":1.1}}])),
            ("rows",json!([{"vertex":1,"weights":{"Head":1}},{"vertex":1,"weights":{"Spine":1}}])),
        ] {
            let mut bad=exact.clone();
            bad[k]=v;
            assert!(verify(bad).is_err(),"{k} should be rejected");
        }
    }
}
