"""Independent reopened weight audit for a narrow typed Rust operation."""
import json
import sys
from pathlib import Path

from mathutils import geometry
sys.path.insert(0,str(Path(__file__).resolve().parent))
from stage15_weights import model, read_weights, export_rest_preview, sha

MAX_TESTED_TRIANGLES = 2_000_000
MAX_INFLUENCES = 4

def pts(obj):
    return [obj.matrix_world @ v.co for v in obj.data.vertices]

def member(objects, name):
    chosen=[obj for obj in objects if obj.type=="MESH" and obj.name==name]
    if len(chosen)!=1:
        raise ValueError("The exact named mesh is not unique in the scene.")
    return chosen[0]

def bary(near,a,b,c):
    n=(b-a).cross(c-a)
    d=n.dot(n)
    if not d>1e-15:
        raise ValueError("The independently matched donor face is degenerate.")
    row=[(b-near).cross(c-near).dot(n)/d,
         (c-near).cross(a-near).dot(n)/d,
         (a-near).cross(b-near).dot(n)/d]
    if min(row)<-1e-5 or abs(sum(row)-1.)>1e-5:
        raise ValueError("Independently projected coordinates are outside the donor face.")
    clipped=[max(0.,x) for x in row]
    return [v/sum(clipped) for v in clipped]

def close_weights(actual, wanted):
    return actual.keys()==wanted.keys() and all(abs(actual[k]-v)<=1e-6 for k,v in wanted.items())

def audit(cfg):
    source,donor,output,preview=(Path(cfg[k]).resolve() for k in ("target","donor","output","preview"))
    if len({source,donor,output,preview})!=4 or preview.exists():
        raise ValueError("Expected three distinct scratch inputs and a new preview.")
    pins={source:cfg["targetHash"],donor:cfg["donorHash"],output:cfg["candidateHash"]}
    if any(sha(p)!=digest for p,digest in pins.items()):
        raise ValueError("An immutable transfer input changed before the independent audit.")

    _, before_meshes, before_skin, before_state=model(source)
    original=read_weights(before_meshes)
    name=cfg["targetObject"]
    target=member(before_meshes,name)
    target_points=pts(target)
    if len(target_points)!=cfg["expectedVertexCount"]:
        raise ValueError("Stale target vertex count.")

    _, donor_meshes, donor_skin, donor_state=model(donor)
    if donor_skin["bones"]!=before_skin["bones"] or donor_state["animationAndSkeleton"]!=before_state["animationAndSkeleton"]:
        raise ValueError("The fixture donor does not bind the exact same saved skeleton and animation state.")
    donor_obj=member(donor_meshes,cfg["donorObject"])
    donor_points=pts(donor_obj)
    donor_rows=read_weights([donor_obj])[donor_obj.name]
    triangles=[tuple(face.vertices) for face in donor_obj.data.polygons]
    selected=set(cfg["vertices"])
    if not selected or len(selected)!=len(cfg["vertices"]) or any(i<0 or i>=len(target_points) for i in selected):
        raise ValueError("Invalid selected region.")
    if not triangles or any(len(face)!=3 for face in triangles) or len(triangles)*len(selected)>MAX_TESTED_TRIANGLES:
        raise ValueError("Donor triangles exceed the independent verification budget.")

    objects, after_meshes, after_skin, after_state=model(output)
    if before_state!=after_state:
        raise ValueError("The candidate changed geometry, hierarchy, animation, bindings or materials.")
    actual=read_weights(after_meshes)
    if actual.keys()!=original.keys() or not 1<=after_skin["maxInfluences"]<=MAX_INFLUENCES:
        raise ValueError("The reopened candidate has unsupported influence counts or missing meshes.")
    for mesh,rows in original.items():
        if len(actual[mesh])!=len(rows) or any(row!=actual[mesh][i] for i,row in enumerate(rows)
              if mesh!=name or i not in selected):
            raise ValueError("An unselected weight row was changed.")

    reported={row["vertex"]:row for row in cfg["expectedRows"]}
    if reported.keys()!=selected or len(cfg["expectedRows"])!=len(selected):
        raise ValueError("The worker reported the wrong vertex set.")
    changed=0; bound=float(cfg["maxDistance"])
    for i in sorted(selected):
        p=target_points[i]
        t=tuple(reported[i]["donorTriangle"])
        if t not in triangles:
            raise ValueError("A reported donor triangle does not exist.")
        abc=[donor_points[k] for k in t]
        closest=geometry.closest_point_on_tri(p,*abc)
        distance=(closest-p).length
        best=min((geometry.closest_point_on_tri(p,*(donor_points[k] for k in face))-p).length
                 for face in triangles)
        if distance>bound+1e-7 or distance-best>1e-6 or abs(distance-reported[i]["distance"])>1e-6:
            raise ValueError("The exact donor face or allowed distance did not match.")
        ratios=bary(closest,*abc)
        allowed=set(cfg["regions"][str(i)])
        wanted={}
        for a,b in cfg["groups"].items():
            if b in allowed:
                wanted[b]=sum(ratios[k]*donor_rows[v].get(a,0.) for k,v in enumerate(t))
        total=sum(wanted.values())
        if total<=1e-8:
            raise ValueError("No valid donor weights in the selected region.")
        expected={group:value/total for group,value in wanted.items() if value>1e-8}
        if not close_weights(actual[name][i],expected) or not close_weights(reported[i]["weights"],expected):
            raise ValueError("A reopened selected row differs from the independently reconstructed result.")
        changed+=int(actual[name][i]!=original[name][i])
    if changed==0:
        raise ValueError("The selected region was a no-op.")
    export_rest_preview(objects,preview)
    if any(sha(p)!=v for p,v in pins.items()):
        raise ValueError("A pinned BLEND changed during the audit.")
    return {"format":1,"mode":"transfer-audit","autoexec":"disabled","sourceHash":pins[source],
            "donorHash":pins[donor],"outputHash":pins[output],"previewHash":sha(preview),
            "changedVertices":changed,"beforeMax":before_skin["maxInfluences"],"afterMax":after_skin["maxInfluences"],
            "vertices":after_skin["vertices"],"triangles":after_skin["triangles"],"bones":after_skin["bones"],
            "reopened":True,"nonWeightStatePreserved":True,"untouchedRowsPreserved":True,
            "exactWeightRowsVerified":True,"previewIsRestPose":True,"deformationQualityVerified":False}

if __name__=="__main__":
    import bpy
    cfg=json.loads(Path(sys.argv[sys.argv.index("--")+1]).read_bytes())
    proof=audit(cfg)
    proof["blenderVersion"]=bpy.app.version_string
    with Path(cfg["report"]).open("x",encoding="utf-8") as f: json.dump(proof,f,indent=2)
