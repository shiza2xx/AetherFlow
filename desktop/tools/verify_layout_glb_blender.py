"""Independent QA: compare Blender imports of originals placed by the layout with the combined GLB."""
import bpy
import hashlib
import json
import sys
from pathlib import Path
from mathutils import Matrix

if not __debug__:
    raise RuntimeError("Run this independent QA without Python assertion optimization.")
if "--" not in sys.argv or len(sys.argv[sys.argv.index("--") + 1:]) != 3:
    raise ValueError("Expected: -- scene-layout.json scene.glb new-verification.json")
layout, combined, report = map(Path, sys.argv[sys.argv.index("--") + 1:])
doc = json.loads(layout.read_bytes())
B = Matrix(((1,0,0,0),(0,0,-1,0),(0,1,0,0),(0,0,0,1)))


def empty():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False


def matrix(i):
    m = i["matrix_column_major"]
    return B @ Matrix([[m[c*4+r] for c in range(4)] for r in range(4)]) @ B.inverted()


def delta(a,b):
    return max(abs(float(x)-float(y)) for x,y in zip(a,b))


def sha(data):
    return hashlib.sha256(data).hexdigest()


def material_fingerprint(m):
    if not m or not m.use_nodes:
        return None
    nodes = m.node_tree.nodes
    def node_sig(node):
        row = {"type":node.type}
        if node.type=="TEX_IMAGE" and node.image:
            im=node.image
            if not im.packed_file:
                raise ValueError(f"{im.name} is not embedded after import")
            row["image"]=[sha(bytes(im.packed_file.data)), list(im.size), im.colorspace_settings.name]
            row["interpolation"]=node.interpolation
            row["extension"]=node.extension
        return row
    shader=next(n for n in nodes if n.type=="BSDF_PRINCIPLED")
    values={}
    for inp in shader.inputs:
        v=getattr(inp,"default_value",None)
        if isinstance(v,(float,int,bool)):values[inp.identifier]=round(float(v),7)
        elif hasattr(v,"__len__"):values[inp.identifier]=[round(float(x),7) for x in v]
    links=sorted((l.from_node.type,l.from_socket.identifier,l.to_node.type,l.to_socket.identifier)
                 for l in m.node_tree.links)
    return json.dumps({"nodes":sorted(json.dumps(node_sig(n),sort_keys=True) for n in nodes),
                       "links":links,"sockets":values},sort_keys=True)


def snapshots(objects, placement=None):
    rows=[]
    for o in objects:
        if o.type!="MESH":
            continue
        me=o.data
        me.calc_loop_triangles()
        world=o.matrix_world if placement is None else placement @ o.matrix_world
        normal=world.to_3x3().inverted_safe().transposed()
        vertices=[tuple(world @ v.co) for v in me.vertices]
        uv=[(layer.name,[tuple(x.uv) for x in layer.data]) for layer in me.uv_layers]
        # Vertex/loop indices, triangle winding, all UVs and used material slots.
        triangles=[(tuple(t.vertices),tuple(t.loops),t.material_index) for t in me.loop_triangles]
        corners=[tuple((normal @ n.vector).normalized()) for n in me.corner_normals]
        mats=[material_fingerprint(m) for m in me.materials]
        # Compare topology/UV/PBR independent of Blender's automatic object suffixes.
        key=sha(json.dumps([len(vertices),triangles,uv,mats],sort_keys=True).encode())
        rows.append((key,vertices,corners,len(triangles),len(mats)))
    return rows

expected={}
for i in doc["instances"]:
    source=next(s for s in doc["sources"] if s["asset"]==i["asset"] and s["sha256"]==i["sha256"])
    rel = Path(source["path"])
    package = layout.parent.resolve()
    f = (package / rel).resolve()
    assert not rel.is_absolute() and ".." not in rel.parts and f.is_relative_to(package), rel
    assert sha(f.read_bytes()) == i["sha256"]
    empty()
    bpy.ops.import_scene.gltf(filepath=str(f))
    expected[i["id"]]=snapshots(bpy.context.scene.objects,matrix(i))

empty()
bpy.ops.import_scene.gltf(filepath=str(combined))
proof=[]
for i in doc["instances"]:
    prefix=f"Instance {i['id']:03} "
    roots=[o for o in bpy.context.scene.objects if o.name.startswith(prefix)]
    assert len(roots)==1, (prefix,[o.name for o in bpy.context.scene.objects if not o.parent])
    root=roots[0]
    md=delta([v for row in root.matrix_world for v in row],[v for row in matrix(i) for v in row])
    assert md<5e-6,(root.name,md)
    actual=snapshots(root.children_recursive)
    remaining=list(actual)
    assert len(remaining)==len(expected[i["id"]])
    pos=normal=tri=materials=0
    for key,v,n,t,m in expected[i["id"]]:
        candidates=[]
        for j,(b,w,k,_,_) in enumerate(remaining):
            if key==b and len(v)==len(w) and len(n)==len(k):
                pv=max([delta(x,y) for x,y in zip(v,w)]+[0])
                nv=max([delta(x,y) for x,y in zip(n,k)]+[0])
                candidates.append((max(pv,nv),j,pv,nv))
        assert candidates,(i["id"],key,len(v),len(n))
        _,j,pv,nv=min(candidates)
        del remaining[j]
        assert pv<1e-5 and nv<1e-4,(i["id"],pv,nv)
        pos=max(pos,pv); normal=max(normal,nv);tri+=t;materials+=m
    assert not remaining
    proof.append({"id":i["id"],"objects":len(actual),"triangles":tri,"materialSlots":materials,
                  "matrixMaxDelta":md,"worldPositionMaxDelta":pos,"worldNormalMaxDelta":normal})
assert sum(p["objects"] for p in proof)==sum(o.type=="MESH" for o in bpy.context.scene.objects)
proof={"blenderVersion":bpy.app.version_string,"sceneSHA256":sha(combined.read_bytes()),
       "placements":proof,"triangles":sum(p["triangles"] for p in proof),
       "topologyAndUvExact":True,"materialInputsAndPackedImagesExact":True}
with report.open("x", encoding="utf-8") as handle:
    json.dump(proof, handle, indent=2)
print(json.dumps(proof,indent=2))
