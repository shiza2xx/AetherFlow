//! Verified disposable Character BLEND part transform kernel. No route adoption here.
use super::{groups::text,static_copy_kernel::{Runner,Step},*};
use crate::projects;
use serde_json::{Value,json};

const MAX_BYTES:u64=128*1024*1024;

#[derive(Clone,Debug,Serialize,Deserialize,PartialEq)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct PartTransform {
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub location:Option<[f64;3]>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub rotation_degrees:Option<[f64;3]>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub scale:Option<[f64;3]>,
}
impl PartTransform {
    fn valid(&self)->bool{
        let bounded=|v:Option<[f64;3]>,lo,hi|v.is_none_or(|a|a.into_iter().all(|x|x.is_finite()&&(lo..=hi).contains(&x)));
        (self.location.is_some()||self.rotation_degrees.is_some()||self.scale.is_some())
            && bounded(self.location,-10000.,10000.) && bounded(self.rotation_degrees,-360.,360.)
            && bounded(self.scale,0.001,100.)
    }
}

pub(crate) struct VerifiedPartTransform{
    pub blend:Vec<u8>,
    pub glb:Vec<u8>,
    pub proof:Value,
}
fn blend_header(bytes:&[u8])->bool{
    bytes.starts_with(b"BLENDER")||bytes.starts_with(&[0x28,0xb5,0x2f,0xfd])
}
fn output(path:&Path, hash:&str, is_blend:bool)->R<Vec<u8>>{
    let file=marked(path)?;
    let n=file.metadata().map_err(err)?.len();
    if !(16..=MAX_BYTES).contains(&n)||!valid_digest(hash){return Err("Invalid transform output size or digest.".into());}
    let mut data=Vec::with_capacity(n as usize);
    if projects::stream(file,&mut data,n)?.1!=hash
        || !(if is_blend{blend_header(&data)}else{data.starts_with(b"glTF")}) {
        return Err("Verified transform output bytes changed.".into());
    }
    Ok(data)
}

pub(crate) fn verified_part_transform(blend:&[u8],source_sha:&str,name:&str,transform:&PartTransform)
    ->R<VerifiedPartTransform>{
    if !(16..=MAX_BYTES).contains(&(blend.len() as u64))||!blend_header(blend)
        || !valid_digest(source_sha)||digest(blend)!=source_sha{
        return Err("Expected exact managed BLEND bytes.".into());
    }
    if name.trim()!=name||name.is_empty()||name.len()>160||name.chars().any(char::is_control)
        || !transform.valid(){return Err("Select an exact mesh and bounded local TRS.".into());}
    let folder=tempfile::Builder::new().prefix("aetherflow-character-transform-").tempdir().map_err(err)?;
    let work=folder.path().canonicalize().map_err(err)?;
    let runner=Runner::prepare(&work,true)?;
    let input=work.join("source.blend");
    let dst=work.join("outputs").join("candidate.blend");
    fs::write(&input,blend).map_err(err)?;
    for (name,script) in [
        ("character_part_transform.py",include_str!("character_part_transform.py")),
        ("transform_assembly.py",include_str!("../../../app/docs/skills/atelier-character-pipeline/scripts/transform_assembly.py")),
        ("validate_workflow.py",include_str!("../../../app/docs/skills/atelier-character-pipeline/scripts/validate_workflow.py")),
        ("preservation_fingerprint.py",include_str!("../../../app/docs/skills/atelier-character-pipeline/scripts/preservation_fingerprint.py")),
        ("gltf_weight_export.py",include_str!("../../../app/docs/skills/aetherflow-character-pipeline/scripts/gltf_weight_export.py")),
    ]{fs::write(work.join(name),script).map_err(err)?;}
    let mut req=json!({"input":input,"output":dst,"inputHash":source_sha,"object":name,"transform":transform});
    let first=runner.step(&work,Step::GeneratePartTransform,&req)?;
    req["blendSha256"]=first["blendSha256"].clone();
    req["glbSha256"]=first["glbSha256"].clone();
    let checked=runner.step(&work,Step::VerifyPartTransform,&req)?;
    let fields=["sourceHash","blenderVersion","blendSha256","glbSha256","protectedSha256","animationFingerprint",
        "triangles","boneCount","maximumInfluences","object","transform","previous","actual","reopened",
        "unchangedOtherObjects","previewRestPoseOnly"];
    if fields.into_iter().any(|k|first[k]!=checked[k]) || checked["object"]!=name
        || checked["transform"]!=json!(transform)||checked["reopened"]!=true||checked["unchangedOtherObjects"]!=true
        || checked["previewRestPoseOnly"]!=true
        || ["protectedSha256","animationFingerprint"].iter().any(|k|!text(&checked,k).is_ok_and(valid_digest))
        || checked["blendSha256"]==source_sha{
        return Err("Independent reopened transform proof did not match.".into());
    }
    let blend=output(&dst,text(&checked,"blendSha256")?,true)?;
    let glb=output(&dst.with_extension("glb"),text(&checked,"glbSha256")?,false)?;
    let scene=glb::parse_staged_bytes("Verified part transform rest preview.glb".into(),glb.clone())?;
    if scene.triangles==0||checked["triangles"]!=scene.triangles ||checked["boneCount"]!=scene.bones{
        return Err("Native rest preview does not match verified model face or bone counts.".into());
    }
    Ok(VerifiedPartTransform{blend,glb,proof:checked})
}
