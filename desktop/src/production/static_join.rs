//! Blender kernel for an explicitly scoped, independently verified static join.
//! This layer writes only private scratch and returns audited bytes.
use super::{asset_working_copy::closed_static, groups::text, static_copy_kernel::{Runner,Step}, *};
use serde_json::{Value,json};
use crate::projects;
use std::collections::{BTreeMap,BTreeSet};

const MAX_STATIC_BYTES:u64=64*1024*1024;
const MAX_JOINED_BYTES:u64=128*1024*1024;
const MAX_TRIANGLES:usize=150_000;

pub(crate) struct Joined {
    pub(crate) glb:Vec<u8>,
    pub(crate) blend:Vec<u8>,
    pub(crate) proof:Value,
}

fn validate_input(data:&[u8], sha:&str, names:&[String])->R<usize>{
    if data.is_empty() || data.len() as u64>MAX_STATIC_BYTES || !valid_digest(sha) || digest(data)!=sha{
        return Err("Use one verified static GLB no larger than 64 MiB.".into());
    }
    closed_static(data)?;
    if !(2..=16).contains(&names.len()) || names.iter().any(|n| n.is_empty() || n.len()>60 || n.chars().any(char::is_control)){
        return Err("Name all 2–16 exact static mesh nodes explicitly.".into());
    }
    let glb=gltf::Gltf::from_slice(data).map_err(err)?;
    let scene=glb.default_scene().or_else(||glb.scenes().next()).ok_or("Static join requires one mesh scene.")?;
    let expected=names.iter().map(String::as_str).collect::<BTreeSet<_>>();
    let present=scene.nodes().map(|n|{
        if n.mesh().is_none() || n.children().len()!=0 ||
            n.mesh().is_some_and(|m|m.primitives().any(|p|
                p.attributes().any(|(a,_)|!matches!(a,gltf::Semantic::Positions|gltf::Semantic::Normals|gltf::Semantic::TexCoords(0..=1)))
            )){
            return Err("Static join supports parentless meshes and their first two UV maps only.".to_owned());
        }
        n.name().ok_or_else(||"Every selected node needs an exact authored name.".to_owned())
    }).collect::<R<Vec<_>>>()?;
    let actual=present.iter().copied().collect::<BTreeSet<_>>();
    if present.len()!=expected.len() || expected.len()!=names.len() || expected!=actual || glb.nodes().len()!=present.len(){
        return Err("Join requires the exact full set of distinct static mesh names.".into());
    }
    let model=glb::parse_staged_bytes("Exact static join source.glb".into(),data.to_vec())?;
    if model.triangles==0 || model.triangles>MAX_TRIANGLES{
        return Err("Static join supports 1–150,000 triangles.".into());
    }
    Ok(model.triangles)
}

fn gather(path:&Path,sha:&str,format:&[u8])->R<Vec<u8>>{
    let f=marked(path)?;
    let len=f.metadata().map_err(err)?.len();
    if !(16..=MAX_JOINED_BYTES).contains(&len){return Err("Invalid verified static join file size.".into());}
    let mut bytes=Vec::with_capacity(len as usize);
    if !valid_digest(sha) || projects::stream(f,&mut bytes,len)?.1!=sha || !bytes.starts_with(format){
        return Err("A verified static join file changed before adoption.".into());
    }
    Ok(bytes)
}

pub(crate) fn verified_static_join(data:&[u8],sha:&str,names:&[String])->R<Joined>{
    let triangles=validate_input(data,sha,names)?;
    let private=tempfile::Builder::new().prefix("aetherflow-static-join-").tempdir().map_err(err)?;
    let work=private.path().canonicalize().map_err(err)?;
    let runner=Runner::prepare(&work,true)?;
    fs::write(work.join("approved.glb"),data).map_err(err)?;
    fs::write(work.join("asset_working_copy.py"),include_str!("asset_working_copy.py")).map_err(err)?;
    fs::write(work.join("asset_static_join.py"),include_str!("asset_static_join.py")).map_err(err)?;
    let mut arguments=json!({"inputHash":sha,"objects":names});
    let generated=runner.step(&work,Step::GenerateStaticJoin,&arguments)?;
    arguments["blendSha256"]=generated["blendSha256"].clone();
    arguments["glbSha256"]=generated["glbSha256"].clone();
    let report=runner.step(&work,Step::VerifyStaticJoin,&arguments)?;
    let keys=["sourceHash","blenderVersion","blendSha256","glbSha256","objects","sourceFaces",
        "triangles","materials","cornerSha256","sourceFaceCoverageVerified","glbAndBlendReopened","staticOnly"];
    let faces=serde_json::from_value::<BTreeMap<String,usize>>(report["sourceFaces"].clone()).map_err(err)?;
    if keys.into_iter().any(|k|generated[k]!=report[k]) || report["triangles"]!=triangles
        || report["objects"]!=json!(names) || report["staticOnly"]!=true || report["sourceFaceCoverageVerified"]!=true
        || report["glbAndBlendReopened"]!=true || !text(&report,"cornerSha256").is_ok_and(valid_digest)
        || faces.len()!=names.len() || (0..names.len()).any(|i|!faces.get(&i.to_string()).is_some_and(|n|*n>0))
        || faces.values().sum::<usize>()!=triangles {
        return Err("Independent read-back of the exact static join failed.".into());
    }
    let blend=gather(&work.join("outputs/joined.blend"),text(&report,"blendSha256")?,b"BLENDER")?;
    let glb=gather(&work.join("outputs/joined.glb"),text(&report,"glbSha256")?,b"glTF")?;
    closed_static(&glb)?;
    let scene=glb::parse_staged_bytes("Verified static join.glb".into(),glb.clone())?;
    if scene.triangles!=triangles || scene.nodes.len()!=1 || scene.bones!=0 {
        return Err("The joined native preview does not contain the one verified static mesh.".into());
    }
    Ok(Joined{glb,blend,proof:report})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore="uses stock Blender 5.3.1 and a separate textured static two-mesh fixture"]
    fn static_join_blender_kernel_reopens_and_rejects_wrong_scope() {
        let file=PathBuf::from(std::env::var_os("AETHERFLOW_QA_STATIC_JOIN_SOURCE").unwrap());
        let data=fs::read(file).unwrap();
        let sha=digest(&data);
        let names=vec!["Correct this node".to_owned(),"Sibling".to_owned()];
        assert!(validate_input(&data,&sha,&[names[0].clone(),names[0].clone()])
            .unwrap_err().contains("exact full set"));
        assert!(validate_input(&data,&"0".repeat(64),&names).is_err());
        let result=verified_static_join(&data,&sha,&names).unwrap();
        assert_eq!(result.proof["triangles"],28);
        assert_eq!(result.proof["sourceFaces"],json!({"0":16,"1":12}));
        assert_eq!(result.proof["materials"],json!(["Copper plinth","Cyan ornament"]));
        assert_eq!(result.proof["blendSha256"],digest(&result.blend));
        assert_eq!(result.proof["glbSha256"],digest(&result.glb));
    }
}
