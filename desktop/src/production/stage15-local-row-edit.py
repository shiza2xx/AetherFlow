"""Edit exact selected weights on a copy and independently reopen it for audit."""
import json
import hashlib
import math
from pathlib import Path
import struct
import sys

import bpy

sys.path.insert(0,str(Path(__file__).resolve().parent))
from stage15_weights import model, read_weights, audit_rows, export_rest_preview, f32, sha


def topology(mesh):
    h=hashlib.sha256()
    for v in mesh.vertices: h.update(struct.pack("<3d",*v.co))
    for e in mesh.edges: h.update(struct.pack("<2I",*e.vertices))
    for polygon in mesh.polygons:
        for i in polygon.vertices: h.update(struct.pack("<I",i))
    for polygon in mesh.polygons:
        for i in polygon.loop_indices: h.update(struct.pack("<I",i))
    return h.hexdigest()


def handle(cfg):
    source, output=(Path(cfg[k]).resolve() for k in ("input","output"))
    if source==output or sha(source)!=cfg["inputHash"]:
        raise ValueError("An exact managed source and distinct candidate are required.")
    objects, meshes, before_skin, state=model(source)
    chosen=[o for o in meshes if o.name==cfg["object"]]
    if len(chosen)!=1 or not 1<=before_skin["maxInfluences"]<=4:
        raise ValueError("Select one exact mesh on a rig already within four influences.")
    obj=chosen[0]
    allowed=set(cfg["allowedGroups"])
    edits=cfg["rows"]
    if (obj.data.users!=1 or len(obj.data.vertices)!=cfg["targetVertexCount"]
            or topology(obj.data)!=cfg["topologySha"] or not 1<=len(edits)<=512
            or not allowed or not allowed.issubset({g.name for g in obj.vertex_groups})):
        raise ValueError("The saved topology, group contract or private candidate did not match.")
    expected=read_weights(meshes)
    changed={}
    seen=set()
    for edit in edits:
        idx=edit["vertex"]
        row=edit["weights"]
        if (type(idx) is not int or idx in seen or not 0<=idx<len(obj.data.vertices)
                or not 1<=len(row)<=4 or not set(row).issubset(allowed)
                or any(not math.isfinite(v) or not 0<v<=1 for v in row.values())):
            raise ValueError("Invalid explicit local weight row.")
        seen.add(idx)
        existing=expected[obj.name][idx]
        if not set(existing).issubset(allowed):
            raise ValueError("The existing vertex has a group outside the selected edit scope.")
        total=math.fsum(row.values())
        want={key:f32(val/total) for key,val in row.items()}
        if any(value<=0 for value in want.values()):
            raise ValueError("An explicit weight cannot round to zero.")
        if existing!=want:
            expected[obj.name][idx]=want
            changed[idx]=(existing,want)
    if not changed:
        raise ValueError("The requested rows would not change the verified source.")
    if cfg["mode"]=="local-edit-apply":
        if output.exists(): raise ValueError("The candidate output already exists.")
        for idx,(old,want) in changed.items():
            for group in old.keys()-want.keys(): obj.vertex_groups[group].remove([idx])
            for group,val in want.items(): obj.vertex_groups[group].add([idx],val,"REPLACE")
        audit_rows(read_weights(meshes),expected)
        bpy.ops.wm.save_as_mainfile(filepath=str(output),check_existing=False)
        if sha(source)!=cfg["inputHash"]: raise ValueError("The managed source changed.")
        return {"sourceHash":cfg["inputHash"],"outputHash":sha(output),"changedVertices":len(changed)}
    if cfg["mode"]!="local-edit-audit" or sha(output)!=cfg["outputHash"]:
        raise ValueError("The exact local-edit candidate hash is required for audit.")
    objects, meshes, skin, verified_state=model(output)
    if state!=verified_state or not 1<=skin["maxInfluences"]<=4:
        raise ValueError("The reopened candidate changed non-weight state or exceeded four influences.")
    audit_rows(read_weights(meshes),expected)
    preview=Path(cfg["preview"]).resolve()
    if preview in (source,output): raise ValueError("Preview must have its own path.")
    export_rest_preview(objects,preview)
    if sha(source)!=cfg["inputHash"] or sha(output)!=cfg["outputHash"]:
        raise ValueError("The verified BLEND files changed during inspection.")
    return {"format":1,"mode":"local-edit-audit","autoexec":"disabled","blenderVersion":bpy.app.version_string,
            "sourceHash":cfg["inputHash"],"outputHash":cfg["outputHash"],"previewHash":sha(preview),
            "changedVertices":len(changed),"beforeMax":before_skin["maxInfluences"],
            "afterMax":skin["maxInfluences"],"vertices":skin["vertices"],"triangles":skin["triangles"],"bones":skin["bones"],
            "reopened":True,"nonWeightStatePreserved":True,"untouchedRowsPreserved":True,
            "exactWeightRowsVerified":True,"previewIsRestPose":True,"deformationQualityVerified":False}


if __name__=="__main__":
    cfg=json.loads(Path(sys.argv[sys.argv.index("--")+1]).read_bytes())
    result=handle(cfg)
    result.update(format=1,mode=cfg["mode"],autoexec="disabled",blenderVersion=bpy.app.version_string)
    with Path(cfg["report"]).open("x",encoding="utf-8") as out: json.dump(result,out,indent=2)
