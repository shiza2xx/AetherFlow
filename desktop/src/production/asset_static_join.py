"""Strict static join kernel: exact closed GLB in, separately verified BLEND and GLB out."""
from collections import Counter
import hashlib
import json
import struct
import sys
from pathlib import Path
import bpy
sys.path.insert(0, str(Path(__file__).resolve().parent))
from asset_working_copy import canonical_hash, open_glb, sha, snapshot

LINEAGE = ("af_source_object", "af_source_face")
MAX_TRIANGLES = 150_000

def inspect(path):
    data=path.read_bytes()
    if len(data)<28 or data[:4]!=b"glTF":
        raise ValueError("Static join needs an exact binary GLB.")
    n,kind=struct.unpack_from("<I4s",data,12)
    if kind!=b"JSON":
        raise ValueError("Missing GLB JSON.")
    doc=json.loads(data[20:n+20])
    size,kind=struct.unpack_from("<I4s",data,n+20)
    if kind!=b"BIN\0" or n+28+size!=len(data):
        raise ValueError("Static join needs one embedded BIN and no trailing chunks.")
    binary=memoryview(data)[n+28:]
    nodes=doc["nodes"]
    if (doc.get("skins") or doc.get("animations") or doc.get("extensionsUsed")
            or len(doc["scenes"])!=1 or set(doc["scenes"][0]["nodes"])!=set(range(len(nodes)))
            or not 1<=len(nodes)<=16 or not all("mesh" in node and not node.get("children") for node in nodes)):
        raise ValueError("Only explicitly named, parentless static mesh nodes can be joined.")
    names=[node.get("name") for node in nodes]
    if len(set(names))!=len(names) or not all(isinstance(x,str) and 0<len(x.encode())<=60 for x in names):
        raise ValueError("Each mesh needs a distinct authored name.")
    for mesh in doc["meshes"]:
        for primitive in mesh["primitives"]:
            if (primitive.get("mode",4)!=4 or primitive.get("targets")
                or any(a not in ("POSITION","NORMAL","TEXCOORD_0","TEXCOORD_1") for a in primitive["attributes"])):
                raise ValueError("Unsupported primitive primitive mode, extra vertex channel or shape key.")
    def texture(info):
        t=doc["textures"][info["index"]]
        im=doc["images"][t["source"]]
        v=doc["bufferViews"][im["bufferView"]]
        p=v.get("byteOffset",0)
        img_hash=hashlib.sha256(binary[p:p+v["byteLength"]]).hexdigest()
        # Keep authored binding and numeric sampler values. An unspecified
        # filter remains unspecified instead of being guessed from Blender.
        sampler=doc.get("samplers",[])[t["sampler"]] if "sampler" in t else {}
        return (img_hash, info.get("texCoord",0),
            [(k,sampler[k]) for k in ("magFilter","minFilter") if k in sampler],
            sampler.get("wrapS",10497),sampler.get("wrapT",10497))
    mats={}
    for mat in doc.get("materials",[]):
        name=mat.get("name")
        if not isinstance(name,str) or not name or name in mats:
            raise ValueError("Use unique named glTF materials.")
        pbr=mat.get("pbrMetallicRoughness",{})
        linked={}
        for key in ("baseColorTexture","metallicRoughnessTexture"):
            if key in pbr: linked[key]=texture(pbr[key])
        for key in ("normalTexture","occlusionTexture","emissiveTexture"):
            if key in mat: linked[key]=texture(mat[key])
        mats[name]=(linked,pbr.get("baseColorFactor",[1,1,1,1]),pbr.get("metallicFactor",1),
                     pbr.get("roughnessFactor",1),mat.get("doubleSided",False),
                     mat.get("alphaMode","OPAQUE"),mat.get("alphaCutoff",.5),
                     mat.get("emissiveFactor",[0,0,0]),
                     mat.get("normalTexture",{}).get("scale",1),
                     mat.get("occlusionTexture",{}).get("strength",1))
    return names,mats

def live_meshes():
    result=[o for o in bpy.context.scene.objects if o.type=="MESH"]
    if (len(result)!=len(bpy.context.scene.objects) or bpy.data.shape_keys or bpy.data.actions
        or any(o.parent or o.modifiers or o.constraints or o.animation_data or o.vertex_groups
               or o.data.color_attributes for o in result)):
        raise ValueError("Static join does not accept rigs, groups, animation, parenting or color attributes.")
    return result

def corner_proof():
    result=[]
    count=0
    materials=set()
    bpy.context.view_layer.update()
    for o in live_meshes():
        m=o.data
        if len(m.uv_layers)>2:
            raise ValueError("At most two original UV maps are supported.")
        m.calc_loop_triangles()
        count+=len(m.loop_triangles)
        if count>MAX_TRIANGLES:
            raise ValueError("Static join triangle limit exceeded.")
        xform=o.matrix_world.to_3x3().inverted().transposed()
        for t in m.loop_triangles:
            material=o.material_slots[t.material_index].material.name if o.material_slots else ""
            materials.add(material)
            corners=[]
            for li in t.loops:
                p=o.matrix_world @ m.vertices[m.loops[li].vertex_index].co
                n=(xform @ m.corner_normals[li].vector).normalized()
                uv=[x for layer in m.uv_layers for x in layer.uv[li].vector]
                corners.append(tuple(round(x,5) or 0 for x in (*p,*n,*uv)))
            rotations=[corners[i:]+corners[:i] for i in range(3)]
            # Cyclic reindexing is allowed; reversed winding is not.
            result.append((material,min(rotations)))
    if not result:
        raise ValueError("Static join source has no triangles.")
    return canonical_hash(sorted(result)), count, sorted(materials)

def lineage(meshes,names):
    count={}
    for i,name in enumerate(names):
        o=next(x for x in meshes if x.name==name)
        mesh=o.data
        if mesh.users!=1 or any(mesh.attributes.get(a) for a in LINEAGE):
            raise ValueError("Shared or already-lineaged source meshes are not editable by static join.")
        root=mesh.attributes.new(LINEAGE[0],"INT","FACE")
        face=mesh.attributes.new(LINEAGE[1],"INT","FACE")
        for polygon in mesh.polygons:
            root.data[polygon.index].value=i
            face.data[polygon.index].value=polygon.index
        count[str(i)]=len(mesh.polygons)
    return count

def prove_lineage(mesh,expected):
    a,b=(mesh.attributes.get(k) for k in LINEAGE)
    if a is None or b is None:
        raise ValueError("Saved joined BLEND lost source-face correspondence.")
    actual=Counter((str(a.data[p.index].value),b.data[p.index].value) for p in mesh.polygons)
    if actual!=Counter((key,x) for key,n in expected.items() for x in range(n)):
        raise ValueError("Saved join dropped or duplicated an original face.")

def run(cfg):
    root=Path.cwd().resolve()
    src=root/"approved.glb"; out=root/"outputs"/"joined.blend"; preview=out.with_suffix(".glb")
    if sha(src)!=cfg["inputHash"]:
        raise ValueError("Static join source bytes changed.")
    source_names,source_materials=inspect(src)
    names=cfg["objects"]
    if not isinstance(names,list) or len(names)<2 or len(names)!=len(set(names)) or set(names)!=set(source_names):
        raise ValueError("Join requires the exact full set of declared mesh object names.")
    open_glb(src)
    meshes=live_meshes()
    if {o.name for o in meshes}!=set(source_names):
        raise ValueError("Blender renamed a selected mesh.")
    geometry=corner_proof()
    before=snapshot()
    counts={str(i):len(bpy.data.objects[name].data.polygons) for i,name in enumerate(names)}
    if cfg["mode"]=="generate-static-join":
        assert counts==lineage(meshes,names)
        bpy.ops.object.select_all(action="DESELECT")
        for obj in meshes:
            obj.select_set(True)
        bpy.context.view_layer.objects.active=bpy.data.objects[names[0]]
        if "FINISHED" not in bpy.ops.object.join():
            raise ValueError("Blender could not join the exact selected static meshes.")
        joined,=live_meshes()
        prove_lineage(joined.data,counts)
        if corner_proof()!=geometry:
            raise ValueError("Join changed a protected corner position, normal, UV, winding or material assignment.")
        bpy.context.preferences.filepaths.save_version=0
        if "FINISHED" not in bpy.ops.wm.save_as_mainfile(filepath=str(out),compress=False):
            raise ValueError("Blender failed to save editable join.")
        if "FINISHED" not in bpy.ops.export_scene.gltf(filepath=str(preview),export_format="GLB",
            export_yup=True,use_selection=True,export_animations=False,export_skins=False):
            raise ValueError("Blender failed to save the static joined GLB.")
    elif cfg["mode"]=="verify-static-join":
        if sha(out)!=cfg["blendSha256"] or sha(preview)!=cfg["glbSha256"]:
            raise ValueError("The saved join bytes changed before independent read-back.")
    else:
        raise ValueError("Unrecognized join worker mode.")
    if "FINISHED" not in bpy.ops.wm.open_mainfile(filepath=str(out),load_ui=False,use_scripts=False):
        raise ValueError("Could not reopen the saved BLEND.")
    joined,=live_meshes()
    prove_lineage(joined.data,counts)
    if corner_proof()!=geometry:
        raise ValueError("Reopened BLEND changed protected corner state.")
    after=snapshot()
    for k in ("materials","groups","images"):
        if before[k]!=after[k]:raise ValueError("Reopened BLEND changed authored material or image data.")
    names_out,out_materials=inspect(preview)
    if len(names_out)!=1 or source_materials!=out_materials:
        raise ValueError("Joined GLB changed material properties, embedded image bytes or binding.")
    open_glb(preview)
    joined,=live_meshes()
    if corner_proof()!=geometry:
        raise ValueError("Joined GLB changed protected corner state after reimport.")
    a,b=sha(out),sha(preview)
    if cfg["mode"]=="verify-static-join" and (a!=cfg["blendSha256"] or b!=cfg["glbSha256"]):
        raise ValueError("Output bytes changed during independent verification.")
    if sha(src)!=cfg["inputHash"]:
        raise ValueError("Source bytes changed during read-back.")
    return {"blendSha256":a,"glbSha256":b,"objects":names,"sourceFaces":counts,
        "triangles":geometry[1],"materials":geometry[2],"cornerSha256":geometry[0],
        "sourceFaceCoverageVerified":True,"glbAndBlendReopened":True,"staticOnly":True}

if __name__=="__main__":
    cfg=json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report=Path(cfg["report"])
    if report.parent!=Path.cwd().resolve():
        raise ValueError("Join report must use the fixed private work directory.")
    try:
        proof=run(cfg)
        report.write_text(json.dumps({"format":1,"mode":cfg["mode"],"autoexec":"disabled",
            "sourceHash":cfg["inputHash"],"blenderVersion":bpy.app.version_string,**proof}),encoding="utf-8")
    except Exception as error:
        report.write_text(json.dumps({"error":str(error)}),encoding="utf-8")
        raise
