// Proposed first Rust boundary for exact same-Character guarded transfer.
// No file path, command, script, or user-supplied candidate bytes are accepted.
use serde::{Deserialize,Serialize};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone,Debug,Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub struct Request {
    pub project_id:String,
    pub character_id:String,
    pub expected_revision:u64,
    pub target_sha:String,
    pub donor_sha:String,
    pub target_object:String,
    pub donor_object:String,
    pub target_vertex_count:u32,
    pub topology_sha:String,
    pub groups:Vec<Mapping>,
    pub selection:Vec<Vertex>,
    pub maximum_distance:f64,
}
#[derive(Clone,Debug,Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub struct Mapping {pub donor_group:String,pub target_group:String}
#[derive(Clone,Debug,Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub struct Vertex {pub vertex:u32,pub allow_groups:Vec<String>}

fn sha(s:&str)->bool {s.len()==64&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}
fn name(s:&str)->bool {!s.is_empty()&&s.trim()==s&&s.len()<=160&&!s.chars().any(char::is_control)}
pub struct Shape {
    pub groups:BTreeMap<String,String>,
    pub selected:BTreeMap<u32,BTreeSet<String>>,
}
pub fn validate(req:&Request)->Result<Shape,&'static str>{
    if ![&req.target_sha,&req.donor_sha,&req.topology_sha].into_iter().all(|s|sha(s))
        ||req.target_sha==req.donor_sha||!(1..=2_000_000).contains(&req.target_vertex_count)
        ||![&req.target_object,&req.donor_object].into_iter().all(|s|name(s))
        ||!req.maximum_distance.is_finite()||req.maximum_distance<=0.||req.maximum_distance>10.
        ||!(1..=128).contains(&req.groups.len())||!(1..=512).contains(&req.selection.len()) {
        return Err("Use two exact managed scenes, valid mesh IDs, explicit groups/vertices, and a finite positive distance.");
    }
    let mut groups=BTreeMap::new();
    let mut mapped=BTreeSet::new();
    for pair in &req.groups {
        if !name(&pair.donor_group)||!name(&pair.target_group)
            ||groups.insert(pair.donor_group.clone(),pair.target_group.clone()).is_some()
            ||!mapped.insert(pair.target_group.clone()) {
            return Err("Map each explicit donor group to one unique target group.");
        }
    }
    let mut selected=BTreeMap::new();
    for row in &req.selection {
        if row.vertex>=req.target_vertex_count||!(1..=16).contains(&row.allow_groups.len()) {
            return Err("Choose a real vertex and its explicit mapped anatomical groups.");
        }
        let set=row.allow_groups.iter().cloned().collect::<BTreeSet<_>>();
        if set.len()!=row.allow_groups.len()||!set.is_subset(&mapped)
            ||selected.insert(row.vertex,set).is_some() {
            return Err("Each selected vertex and allowed mapped group must be unique.");
        }
    }
    Ok(Shape{groups,selected})
}

#[derive(Deserialize,Serialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub struct Report {
    pub schema_version:u32,
    pub autoexec:String,
    pub input_hashes:[String;2],
    pub target_topology_fingerprint:String,
    pub output_hash:String,
    pub affected_vertices:Vec<Measurement>,
    pub unselected_weights_preserved:bool,
    pub skeleton_preserved:bool,
    pub actions_preserved:bool,
    pub target_mesh_count:u32,
    pub max_distance:f64,
    pub blender_version:String,
}
#[derive(Deserialize,Serialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub struct Measurement {
    pub vertex:u32,
    pub donor_triangle:[u32;3],
    pub distance:f64,
    pub weights:BTreeMap<String,f64>,
}

pub fn verify_report(req:&Request,shape:&Shape,report:&Report,actual_candidate_sha:&str)->Result<(),&'static str>{
    if report.schema_version!=1 || report.autoexec!="disabled-by-runner"
        ||report.input_hashes[0]!=req.target_sha||report.input_hashes[1]!=req.donor_sha
        ||report.target_topology_fingerprint!=req.topology_sha||report.output_hash!=actual_candidate_sha
        ||!sha(actual_candidate_sha)||actual_candidate_sha==req.target_sha||actual_candidate_sha==req.donor_sha
        ||!report.unselected_weights_preserved||!report.skeleton_preserved||!report.actions_preserved
        ||report.target_mesh_count==0 || report.max_distance!=req.maximum_distance
        ||report.affected_vertices.len()!=shape.selected.len() || !report.blender_version.starts_with("5.3.") {
        return Err("Blender evidence did not match the exact immutable request and candidate.");
    }
    let mut seen=BTreeSet::new();
    for row in &report.affected_vertices {
        let allowed=shape.selected.get(&row.vertex).ok_or("Unexpected affected vertex.")?;
        if !seen.insert(row.vertex)||!row.distance.is_finite()||row.distance<0.
            ||row.distance>req.maximum_distance+1e-7||row.weights.is_empty()
            ||row.donor_triangle[0]==row.donor_triangle[1]||row.donor_triangle[0]==row.donor_triangle[2]
            ||row.donor_triangle[1]==row.donor_triangle[2]
            ||row.weights.iter().any(|(k,v)|!allowed.contains(k)||!v.is_finite()||*v<=0.||*v>1.)
            ||(row.weights.values().sum::<f64>()-1.).abs()>1e-5 {
            return Err("An affected vertex lacks exact distance, group or normalization evidence.");
        }
    }
    Ok(())
}
