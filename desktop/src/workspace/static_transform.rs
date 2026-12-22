//! Deterministic static-node transform prototype, not a live MCP operation.
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use std::{borrow::Cow,collections::{BTreeMap,BTreeSet}};

#[derive(Clone,Debug,Deserialize,Serialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct Transform {
    pub location:Option<[f64;3]>,
    pub rotation_degrees:Option<[f64;3]>,
    pub scale:Option<[f64;3]>,
}

impl Transform {
    fn valid(&self)->bool{
        let limits=|value:Option<[f64;3]>,min:f64,max:f64|
            value.is_none_or(|v|v.into_iter().all(|x|x.is_finite() && (min..=max).contains(&x)));
        (self.location.is_some() || self.rotation_degrees.is_some() || self.scale.is_some())
            && limits(self.location,-10000.0,10000.0)
            && limits(self.rotation_degrees,-360.0,360.0)
            && limits(self.scale,0.001,100.0)
    }
}

/// Quaternion Rz * Ry * Rx, encoded in glTF [x,y,z,w] order.
fn rotation_xyz(degrees:[f64;3])->[f64;4]{
    let [x,y,z]=degrees.map(|a|a.to_radians()*0.5);
    let (sx,cx)=x.sin_cos();
    let (sy,cy)=y.sin_cos();
    let (sz,cz)=z.sin_cos();
    let mut q=[sx*cy*cz-cx*sy*sz, cx*sy*cz+sx*cy*sz, cx*cy*sz-sx*sy*cz,
        cx*cy*cz+sx*sy*sz];
    // Equivalent signs normalize to one stable stored quaternion.
    if q[3]<0.0{q=q.map(|v|-v);}
    q.map(|v|if v.abs()<1.0e-14{0.0}else{v})
}

fn set_if_changed<const N:usize>(node:&mut Value,key:&str,value:[f64;N],default:[f64;N],rotation:bool)->Result<bool,String>{
    let previous=match node.get(key){
        None=>default,
        Some(v)=>{
            let values=v.as_array().filter(|v|v.len()==N).ok_or("One selected local transform is malformed.")?;
            let mut result=[0.0;N];
            for (i,value) in values.iter().enumerate(){
                result[i]=value.as_f64().filter(|v|v.is_finite()).ok_or("One selected local transform is malformed.")?;
            }
            result
        }
    };
    let same=|sign:f64|previous.iter().zip(value).all(|(a,b)|(sign*a-b).abs()<1.0e-10);
    if same(1.0) || rotation && same(-1.0){return Ok(false);}
    node[key]=json!(value.iter().collect::<Vec<_>>());
    Ok(true)
}

pub(crate) fn patch_static_nodes(raw:&[u8],transforms:&BTreeMap<String,Transform>)->Result<(Vec<u8>,Vec<usize>),String>{
    if transforms.is_empty() || transforms.len()>32 ||
        transforms.iter().any(|(name,spec)|name.is_empty() || name.len()>96 ||
            name.chars().any(char::is_control) || !spec.valid())
    {return Err("Provide bounded local TRS values for 1–32 exact mesh nodes.".into());}
    let mut envelope=gltf::binary::Glb::from_slice(raw).map_err(|e|e.to_string())?;
    let mut document:Value=serde_json::from_slice(&envelope.json).map_err(|e|e.to_string())?;
    for name in ["skins","animations"]{
        if document.get(name).is_some_and(|v|!v.as_array().is_some_and(Vec::is_empty)){
            return Err("Static assembly transforms do not accept skinned or animated assets.".into());
        }
    }
    let nodes=document["nodes"].as_array_mut().ok_or("The source GLB has no named nodes.")?;
    let mut indexes=BTreeMap::new();
    let mut ambiguous=BTreeSet::new();
    for (i,n) in nodes.iter().enumerate(){
        if let Some(name)=n["name"].as_str() && transforms.contains_key(name)
            && indexes.insert(name.to_owned(),i).is_some(){ambiguous.insert(name.to_owned());}
    }
    if !ambiguous.is_empty(){return Err("An object name is ambiguous in this exact GLB.".into());}
    if indexes.len()!=transforms.len(){return Err("A requested object is absent from this exact GLB.".into());}
    for i in indexes.values(){
        let node=&nodes[*i];
        if node["mesh"].as_u64().is_none() || node.get("matrix").is_some() ||
            node.get("skin").is_some() || node.get("extensions").is_some() ||
            node.get("children").is_some_and(|v|!v.as_array().is_some_and(Vec::is_empty))
        {
            return Err("Only static leaf mesh nodes with explicit local TRS can be modified.".into());
        }
    }
    let mut touched=Vec::new();
    for (name,spec) in transforms{
        let i=indexes[name];
        let mut changed=false;
        if let Some(value)=spec.location{changed|=set_if_changed(&mut nodes[i],"translation",value,[0.;3],false)?;}
        if let Some(value)=spec.rotation_degrees{changed|=set_if_changed(&mut nodes[i],"rotation",rotation_xyz(value),[0.,0.,0.,1.],true)?;}
        if let Some(value)=spec.scale{changed|=set_if_changed(&mut nodes[i],"scale",value,[1.;3],false)?;}
        if changed{touched.push(i);}
    }
    if touched.len()!=indexes.len(){return Err("At least one chosen node transform did not change.".into());}
    let mut encoded=serde_json::to_vec(&document).map_err(|e|e.to_string())?;
    encoded.resize(encoded.len().next_multiple_of(4),b' ');
    envelope.json=Cow::Owned(encoded);
    let result=envelope.to_vec().map_err(|e|e.to_string())?;
    let decoded=gltf::binary::Glb::from_slice(&result).map_err(|e|e.to_string())?;
    if decoded.bin!=envelope.bin{return Err("The original GLB binary geometry buffer changed.".into());}
    touched.sort_unstable();
    Ok((result,touched))
}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::asset_studio_jobs::catalog::image_roles::readiness::textured_fixture;
    fn change_json(raw:&[u8],edit:impl FnOnce(&mut Value))->Vec<u8>{
        let mut glb=gltf::binary::Glb::from_slice(raw).unwrap();
        let mut doc:Value=serde_json::from_slice(&glb.json).unwrap();
        edit(&mut doc);
        let mut out=serde_json::to_vec(&doc).unwrap();
        out.resize(out.len().next_multiple_of(4),b' ');
        glb.json=Cow::Owned(out);
        glb.to_vec().unwrap()
    }

    fn two_nodes()->Vec<u8>{
        change_json(&textured_fixture(false),|doc|{
            doc["nodes"][0]["name"]=json!("Editable node");
            let mut sibling=doc["nodes"][0].clone();
            sibling["name"]=json!("Other node");
            sibling["translation"]=json!([1.0,0.0,0.0]);
            let versions=doc["nodes"].as_array_mut().unwrap();
            let index=versions.len();
            versions.push(sibling);
            doc["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(index));
        })
    }

    fn request(location:[f64;3],rotation_degrees:[f64;3])->BTreeMap<String,Transform>{
        BTreeMap::from([("Editable node".into(),Transform{location:Some(location),
            rotation_degrees:Some(rotation_degrees),scale:None})])
    }

    #[test]
    fn static_node_transform_preserves_other_nodes_uv_material_and_binary() {
        let raw=two_nodes();
        let before=gltf::binary::Glb::from_slice(&raw).unwrap();
        let old:Value=serde_json::from_slice(&before.json).unwrap();
        let (transformed,touched)=patch_static_nodes(&raw,&request([0.2,0.3,-0.4],[90.0,0.0,90.0])).unwrap();
        let after=gltf::binary::Glb::from_slice(&transformed).unwrap();
        assert_eq!(touched,[0]);assert_eq!(before.bin,after.bin);
        let mut out:Value=serde_json::from_slice(&after.json).unwrap();
        assert_eq!(out["nodes"][0]["translation"],json!([0.2,0.3,-0.4]));
        assert!(out["nodes"][0]["rotation"].as_array().unwrap().iter().all(|v|(v.as_f64().unwrap()-0.5).abs()<1e-12));
        out["nodes"][0]=old["nodes"][0].clone();
        assert_eq!(old,out);
    }

    #[test]
    fn static_node_transform_refuses_siblings_by_name_alias_and_noops(){
        let raw=two_nodes();
        let ambiguous=change_json(&raw,|doc|doc["nodes"][1]["name"]=json!("Editable node"));
        let child=change_json(&raw,|doc|doc["nodes"][0]["children"]=json!([1]));
        let rotating=request([0.0,0.1,0.0],[0.0;3]);
        assert!(patch_static_nodes(&raw,&request([0.0;3],[0.0;3])).is_err());
        assert!(patch_static_nodes(&ambiguous,&rotating).unwrap_err().contains("ambiguous"));
        assert!(patch_static_nodes(&child,&rotating).unwrap_err().contains("leaf"));
        let wrong=change_json(&raw,|doc|doc["nodes"][0]["name"]=json!("Not selected"));
        assert!(patch_static_nodes(&wrong,&rotating).unwrap_err().contains("absent"));
    }
}

#[derive(Clone,Debug,Deserialize,Serialize,PartialEq,Eq)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct Receipt{
    request_sha256:String,
    exact_nodes:Vec<usize>,
}

impl Receipt{
    pub(crate) fn valid(&self)->bool{
        crate::characters::valid_digest(&self.request_sha256) &&
            (1..=32).contains(&self.exact_nodes.len()) &&
            self.exact_nodes.windows(2).all(|w|w[0]<w[1])
    }
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub(crate) struct StageRequest{
    project_id:String,
    id:String,
    expected_current_sha256:String,
    transforms:BTreeMap<String,Transform>,
}

pub(crate) fn stage(
    root:&std::path::Path,project:&str,req:StageRequest,
)->Result<Value,String>{
    use crate::{assets_catalog,characters,glb,projects,viewer_inspect,workspace::{Review,Revision,manual_versions::ManualVersion}};
    use sha2::{Digest,Sha256};
    use std::path::Path;
    if req.project_id!=project{return Err("The requested project does not match this session.".into());}
    if !assets_catalog::valid_id(&req.id) || !characters::valid_digest(&req.expected_current_sha256){
        return Err("Use the exact native static Asset card and current SHA-256.".into());
    }
    let relative=Path::new("assets").join(&req.id);
    let folder=root.join(&relative);
    let scope=||viewer_inspect::check_card_path(root,project,&req.id,&folder);
    scope()?;
    let catalog=||projects::open_regular_member(root,Path::new(assets_catalog::INDEX))
        .and_then(assets_catalog::Catalog::from_stream);
    let base_catalog=catalog()?;
    let saved:Review=viewer_inspect::review(root,&folder)?;
    let current=saved.current.as_ref().filter(|a|a.id()==req.expected_current_sha256)
        .ok_or("Current changed; select the exact active native Asset revision.")?;
    let member=current.path(&relative);
    let read=||projects::open_regular_member(root,&member);
    let input=read()?;
    let stamp=input.metadata().map_err(|e|e.to_string())?;
    if !(1..=64*1024*1024).contains(&stamp.len()){return Err("Use a nonempty native static Asset GLB no larger than 64 MiB.".into());}
    let original=glb::sized_verified_bytes(input,stamp.len(),current.id())?;
    let (generated,exact_nodes)=patch_static_nodes(&original,&req.transforms)?;
    let audit=glb::parse_staged_bytes("Transformed Asset.glb".into(),generated.clone())?;
    if exact_nodes.iter().any(|wanted|!audit.parts.iter().any(|p|
        !p.tris.is_empty() && p.owner.as_ref().is_some_and(|(node,_)|node==wanted)
    )){
        return Err("Every selected node must contribute triangles to the active GLB scene.".into());
    }
    drop(audit);
    let sha=format!("{:x}",Sha256::digest(&generated));
    if sha==current.id(){return Err("The requested local transforms did not change the Asset.".into());}
    let packet=serde_json::to_vec(&req.transforms).map_err(|e|e.to_string())?;
    let receipt=Receipt{request_sha256:format!("{:x}",Sha256::digest(packet)),exact_nodes};
    let manual=ManualVersion{asset_id:req.id.clone(),baseline_sha256:current.id().into(),
        static_transform:Some(receipt.clone()),static_join:None,fbx_source:None,obj_source:None,gltf_source:None,zip_source:None};
    let replay=saved.candidate.as_ref().is_some_and(|r|r.id()==sha && r.manual_version.as_ref()==Some(&manual));
    if saved.candidate.is_some()&&!replay{return Err("Resolve the existing Candidate before staging a transform.".into());}
    if saved.previous.as_ref().is_some_and(|r|r.id()==sha)||saved.archived().iter().any(|r|r.id()==sha){
        return Err("That exact transform already exists in native history. Restore it explicitly.".into());
    }
    let _catalog=projects::lease(root,".assets.lock")?;
    let _review=saved.lock(&folder)?;
    scope()?;
    if catalog()?!=base_catalog || viewer_inspect::review(root,&folder)?!=saved ||
        !viewer_inspect::same_object(&stamp,&read()?.metadata().map_err(|e|e.to_string())?){
        return Err("The Asset or its registered Current changed during the transform.".into());
    }
    if replay{
        let existing=projects::open_regular_member(root,&saved.candidate.as_ref().expect("exact replay").path(&relative))?;
        if projects::stream(existing,std::io::sink(),generated.len() as u64)?.1!=sha{
            return Err("The saved transform Candidate no longer matches its exact checksum.".into());
        }
    }else{
        let version=Revision{ id:sha.clone(),name:"Transformed Asset.glb".into(),prop_return:None,
            texture_edit:None,geometry_edit:None,manual_version:Some(manual)};
        saved.stage_audited_candidate_locked(&folder,&generated,version)?;
    }
    Ok(json!({"projectId":project,"assetId":req.id,"parentArtifactId":req.expected_current_sha256,
        "artifactId":sha,"transformReceipt":receipt,"status":"pending-review","idempotent":replay,
        "approved":false,"startsBlender":false}))
}

#[cfg(test)]
#[test]
fn native_static_transform_stages_distinct_candidate_without_moving_sibling_or_current(){
    use crate::{assets_catalog::{Catalog,Kind},projects,workspace::{Review,Slot}};
    use crate::asset_studio_jobs::catalog::image_roles::readiness::textured_fixture;
    use std::fs;
    let tmp=tempfile::tempdir().unwrap();
    let lib=projects::Library::at(tmp.path().join("library"));
    let project=lib.create("Real static transform").unwrap();
    let baseline=if let Some(real)=std::env::var_os("AETHERFLOW_QA_TRANSFORM_REAL_GLB"){
        fs::read(real).unwrap()
    }else{
    let from=textured_fixture(false);
    let mut glb=gltf::binary::Glb::from_slice(&from).unwrap();
    let mut doc:Value=serde_json::from_slice(&glb.json).unwrap();
    doc["nodes"][0]["name"]=json!("Correct this node");
    let mut second=doc["nodes"][0].clone();
    second["name"]=json!("Sibling");
    second["translation"]=json!([2.,3.,4.]);
    let nodes=doc["nodes"].as_array_mut().unwrap();
    let idx=nodes.len();nodes.push(second);
    doc["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(idx));
    let mut bytes=serde_json::to_vec(&doc).unwrap();
    bytes.resize(bytes.len().next_multiple_of(4),b' ');
    glb.json=Cow::Owned(bytes);
    glb.to_vec().unwrap()
    };
    let glb=gltf::binary::Glb::from_slice(&baseline).unwrap();
    let doc:Value=serde_json::from_slice(&glb.json).unwrap();
    let exact_node=|name:&str|doc["nodes"].as_array().unwrap().iter().position(|node|node["name"]==name).unwrap();
    let target=exact_node("Correct this node");
    let idx=exact_node("Sibling");
    let (cat,review)=Catalog::open(&project.root).unwrap().add(&project.root,"Original.glb",Kind::Modular,&baseline).unwrap();
    let card=cat.selected().unwrap();
    let folder=card.path(&project.root);
    let source=review.get(Slot::Current).unwrap();
    let mut hidden_doc=doc.clone();
    for scene in hidden_doc["scenes"].as_array_mut().unwrap(){
        if let Some(nodes)=scene["nodes"].as_array_mut(){
            nodes.retain(|n|n.as_u64()!=Some(target as u64));
        }
    }
    let hidden_catalog=Catalog::open(&project.root).unwrap();
    let mut hidden_glb=gltf::binary::Glb::from_slice(&baseline).unwrap();
    let mut hidden_json=serde_json::to_vec(&hidden_doc).unwrap();
    hidden_json.resize(hidden_json.len().next_multiple_of(4),b' ');
    hidden_glb.json=Cow::Owned(hidden_json);
    let (hidden_catalog,hidden_review)=hidden_catalog.add(&project.root,"Hidden target.glb",Kind::Modular,
        &hidden_glb.to_vec().unwrap()).unwrap();
    let hidden=hidden_catalog.selected().unwrap();
    let failure=stage(&project.root,&project.info.id,StageRequest{project_id:project.info.id.clone(),
        id:hidden.id.clone(),expected_current_sha256:hidden_review.get(Slot::Current).unwrap().id().into(),
        transforms:BTreeMap::from([("Correct this node".into(),Transform{location:Some([1.0,2.0,-3.0]),
            rotation_degrees:None,scale:None})])}).unwrap_err();
    assert!(failure.contains("active GLB scene"),"{failure}");
    assert!(Review::open(&hidden.path(&project.root)).unwrap().candidate.is_none());
    let request=||StageRequest{project_id:project.info.id.clone(),id:card.id.clone(),
        expected_current_sha256:source.id().into(),transforms:BTreeMap::from([
            ("Correct this node".into(),Transform{location:Some([0.25,-0.5,0.75]),rotation_degrees:Some([25.0,-40.0,67.0]),scale:Some([1.25,0.75,1.5])})
        ])};
    let mut stale=request();stale.expected_current_sha256="a".repeat(64);
    assert!(stage(&project.root,&project.info.id,stale).is_err());
    assert!(Review::open(&folder).unwrap().candidate.is_none());
    let result=if let Some(binary)=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY"){
        use std::io::Write;
        use std::process::{Command,Stdio};
        let worker=|arguments:Value|{
            let lines=[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"blender_assembly_transform",
                    "arguments":arguments}}),
            ];
            let mut child=Command::new(&binary).arg("--project-mcp").arg(&project.root)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            {
                let mut to=child.stdin.take().unwrap();
                for line in lines{writeln!(to,"{line}").unwrap();}
            }
            let done=child.wait_with_output().unwrap();
            assert!(done.status.success(),"{}",String::from_utf8_lossy(&done.stderr));
            let reply:Value=serde_json::from_slice(done.stdout.split(|x|*x==b'\n').nth(1).unwrap()).unwrap();
            assert_eq!(reply["id"],2);
            let result=&reply["result"];
            let message=result["content"][0]["text"].as_str().unwrap();
            assert!(!message.contains(project.root.to_str().unwrap()));
            (result["isError"].as_bool().unwrap(),serde_json::from_str::<Value>(message).unwrap())
        };
        let args=json!({"projectId":project.info.id,"id":card.id,
            "expectedCurrentSha256":source.id(),"transforms":{"Correct this node":{
                "location":[0.25,-0.5,0.75],"rotationDegrees":[25.0,-40.0,67.0],"scale":[1.25,0.75,1.5]}}});
        let mut foreign=args.clone();
        foreign["projectId"]=json!("outside-project");
        assert!(worker(foreign).0);
        let mut injected=args.clone();
        injected["path"]=json!("/not-an-input");
        assert!(worker(injected).0);
        assert!(Review::open(&folder).unwrap().candidate.is_none());
        let (err,reply)=worker(args);
        assert!(!err,"{reply}");
        reply["data"].clone()
    }else{stage(&project.root,&project.info.id,request()).unwrap()};
    assert_eq!(result["approved"],false);
    assert_eq!(result["startsBlender"],false);
    assert_eq!(fs::read(source.path(&folder)).unwrap(),baseline);
    let saved=Review::open(&folder).unwrap();
    assert_eq!(saved.get(Slot::Current).unwrap().id(),source.id());
    let candidate=saved.get(Slot::Candidate).unwrap();
    let out=fs::read(candidate.path(&folder)).unwrap();
    let output=gltf::binary::Glb::from_slice(&out).unwrap();
    assert_eq!(glb.bin,output.bin);
    let result_doc:Value=serde_json::from_slice(&output.json).unwrap();
    assert_eq!(result_doc["nodes"][target]["translation"],json!([0.25,-0.5,0.75]));
    assert_eq!(result_doc["nodes"][idx],doc["nodes"][idx]);
    assert_eq!(stage(&project.root,&project.info.id,request()).unwrap()["idempotent"],true);
    let manifest=crate::viewer_inspect::native_asset_manifest(&project.root,&project.info.id,&card.id,
        crate::viewer_inspect::ManifestSlot::parse("candidate").unwrap(),candidate.id(),false).unwrap();
    assert_eq!(manifest["revision"]["manualVersion"]["provenance"],"native-static-node-transform");
    assert_eq!(manifest["dependencies"][0]["kind"],"transformBaseline");
    if let Some(path)=std::env::var_os("AETHERFLOW_QA_TRANSFORM_FIXTURES"){
        let folder=std::path::PathBuf::from(path);
        fs::write(folder.join("before.glb"),&baseline).unwrap();
        fs::write(folder.join("after.glb"),&out).unwrap();
        let a=crate::glb::load(&folder.join("before.glb")).unwrap();
        let b=crate::glb::load(&folder.join("after.glb")).unwrap();
        let frame=Some((a.min.min(b.min),a.max.max(b.max)));
        for (name,yaw,pitch) in [("front",0.0,0.0),("side",1.5707963,0.0),("oblique",0.66,0.45)]{
            let view=crate::raster::View{yaw,pitch,zoom:1.0,pan:glam::Vec2::ZERO,
                look:crate::raster::Look::Material,frame};
            let a=crate::raster::render(&a,view,520,420);
            let b=crate::raster::render(&b,view,520,420);
            assert!(a.pixels().zip(b.pixels()).filter(|(a,b)|a!=b).count()>30,"{name}");
            a.save(folder.join(format!("before-{name}.png"))).unwrap();
            b.save(folder.join(format!("after-{name}.png"))).unwrap();
        }
        fs::write(folder.join("expected.json"),serde_json::to_vec_pretty(&json!({
           "changed":"Correct this node","translation":[0.25,-0.5,0.75],
           "eulerDegrees":[25.0,-40.0,67.0],"scale":[1.25,0.75,1.5]
        })).unwrap()).unwrap();
    }
}
