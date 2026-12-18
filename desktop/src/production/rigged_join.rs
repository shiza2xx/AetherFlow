//! Blender 5.3 exact rigged join evidence, no route or artifact mutation here.
use super::{groups::text,static_copy_kernel::{Runner,Step},*};
use crate::projects;
use serde_json::{Value,json};

const MAX_BYTES:u64=128*1024*1024;

pub(crate) struct RiggedJoin {
    pub(crate) blend:Vec<u8>,
    pub(crate) glb:Vec<u8>,
    pub(crate) proof:Value,
}

fn blend_header(bytes:&[u8])->bool{
    bytes.starts_with(b"BLENDER") || bytes.starts_with(&[0x28,0xb5,0x2f,0xfd])
}
fn output(path:&Path, sha:&str, signature:&[u8])->R<Vec<u8>> {
    let file=marked(path)?;
    let n=file.metadata().map_err(err)?.len();
    if !(16..=MAX_BYTES).contains(&n) || !valid_digest(sha){return Err("Invalid managed join output size or checksum.".into());}
    let mut data=Vec::with_capacity(n as usize);
    if projects::stream(file,&mut data,n)?.1!=sha || !(if signature==b"BLENDER"{blend_header(&data)}else{data.starts_with(signature)}){
        return Err("The verified rigged join output changed before adoption.".into());
    }
    Ok(data)
}

pub(crate) fn verified_rigged_join(blend:&[u8],source_sha:&str,names:&[String])->R<RiggedJoin>{
    if !(16..=MAX_BYTES).contains(&(blend.len() as u64)) || !blend_header(blend)
        || !valid_digest(source_sha) || digest(blend)!=source_sha {
        return Err("The exact managed local rigged BLEND is invalid or changed.".into());
    }
    let unique=names.iter().collect::<std::collections::BTreeSet<_>>();
    if !(2..=16).contains(&names.len()) || unique.len()!=names.len()
        || names.iter().any(|n|n.is_empty()||n.len()>60||n.chars().any(char::is_control)){
        return Err("Name the complete set of 2–16 distinct source meshes in join order.".into());
    }
    let folder=tempfile::Builder::new().prefix("aetherflow-rigged-join-").tempdir().map_err(err)?;
    let work=folder.path().canonicalize().map_err(err)?;
    let runner=Runner::prepare(&work,true)?;
    let src=work.join("approved-rig.blend");
    let dst=work.join("outputs").join("joined-rig.blend");
    fs::write(&src,blend).map_err(err)?;
    for (name,script) in [
        ("asset_rig_join.py",include_str!("asset_rig_join.py")),
        ("rig_join_witness.py",include_str!("rig_join_witness.py")),
        ("asset_working_copy.py",include_str!("asset_working_copy.py")),
        ("join_assembly.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/join_assembly.py")),
        ("preservation_fingerprint.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/preservation_fingerprint.py")),
        ("gltf_weight_export.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/gltf_weight_export.py")),
    ] {fs::write(work.join(name),script).map_err(err)?;}
    let mut req=json!({"input":src,"output":dst,"objects":names,"inputHash":source_sha});
    let first=runner.step(&work,Step::GenerateRiggedJoin,&req)?;
    req["blendSha256"]=first["blendSha256"].clone();
    req["glbSha256"]=first["glbSha256"].clone();
    let checked=runner.step(&work,Step::VerifyRiggedJoin,&req)?;
    let fields=["sourceHash","blenderVersion","blendSha256","glbSha256","triangles","boneCount","objects",
        "minimumPositiveWeight","maximumInfluences","materialMapSha256","cornerWeightSha256","faceLineageSha256",
        "editableRestSha256","animationFingerprint","faceLineageVerified","blenderReopened","allPositiveCornerWeightsVerified"];
    if fields.into_iter().any(|k|first[k]!=checked[k]) || checked["objects"]!=json!(names) ||
        checked["faceLineageVerified"]!=true || checked["blenderReopened"]!=true ||
        checked["allPositiveCornerWeightsVerified"]!=true ||
        !checked["minimumPositiveWeight"].as_f64().is_some_and(|v|v>0. && v<=1.) ||
        !checked["maximumInfluences"].as_u64().is_some_and(|v|(1..=128).contains(&v)) ||
        ["materialMapSha256","cornerWeightSha256","faceLineageSha256","editableRestSha256","animationFingerprint"]
            .iter().any(|k|!text(&checked,k).is_ok_and(valid_digest)) {
        return Err("Independent rigged join lineage, animation or all-positive weight proof did not match.".into());
    }
    let new_blend=output(&dst,text(&checked,"blendSha256")?,b"BLENDER")?;
    let preview=output(&dst.with_extension("glb"),text(&checked,"glbSha256")?,b"glTF")?;
    let scene=glb::parse_staged_bytes("Verified rigged join.glb".into(),preview.clone())?;
    if scene.nodes.len()!=1||scene.bones==0||scene.triangles==0||checked["boneCount"]!=scene.bones
        ||checked["triangles"]!=scene.triangles {
        return Err("The native rigged preview geometry disagrees with independent Blender read-back.".into());
    }
    Ok(RiggedJoin{blend:new_blend,glb:preview,proof:checked})
}

#[cfg(test)]
#[test]
#[ignore="requires stock Blender 5.3.1 and the exact two-mesh six-weight animation fixture"]
fn rigged_join_preserves_small_influences_and_reopens_all_private_outputs(){
    let path=PathBuf::from(std::env::var_os("AETHERFLOW_QA_RIGGED_JOIN_SOURCE").unwrap());
    let data=fs::read(&path).unwrap(); let sha=digest(&data);
    let names=vec!["Rigged Body Part".to_owned(),"Rigged Trim Part".to_owned()];
    assert!(verified_rigged_join(&data,&sha,&[names[0].clone(),names[0].clone()]).is_err());
    let result=verified_rigged_join(&data,&sha,&names).unwrap();
    assert_eq!(result.proof["maximumInfluences"],6);
    assert_eq!(result.proof["boneCount"],6);
    assert_eq!(result.proof["triangles"],24);
    assert!(result.proof["minimumPositiveWeight"].as_f64().unwrap()<0.00004);
    assert_eq!(digest(&result.blend),result.proof["blendSha256"]);
    assert_eq!(digest(&result.glb),result.proof["glbSha256"]);
    assert_eq!(digest(&fs::read(path).unwrap()),sha);
}

#[path="rigged_join_scope.rs"]
mod scope;
pub(crate) use scope::{PrepareCharacterJoin,prepare_character,CharacterJoinPreview};
