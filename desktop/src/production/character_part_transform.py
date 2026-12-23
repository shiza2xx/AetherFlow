"""Bounded independent read-back of the bundled legacy Character part transform."""
import sys,json,math,hashlib
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import bpy
import transform_assembly
import validate_workflow as validator
from gltf_weight_export import export_glb_preserving_all_weights, temporary_armature_mesh_parents_for_gltf

def sha(p): return validator.sha_file(p)
def stable(v):
    return hashlib.sha256(json.dumps(v,sort_keys=True,separators=(",",":"),allow_nan=False).encode()).hexdigest()

def matrix(m): return [[round(float(v),7) for v in row] for row in m]
def trs(obj):
    return {"location":[float(x) for x in obj.location],
            "rotationDegrees":[math.degrees(float(x)) for x in obj.rotation_euler],
            "scale":[float(x) for x in obj.scale]}
def same(a,b):
    return all(abs(x-y)<=1e-5*max(1.,abs(y)) for x,y in zip(a,b))

def opened(path):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    if "FINISHED" not in bpy.ops.wm.open_mainfile(filepath=str(path),load_ui=False,use_scripts=False):
        raise ValueError("Unable to reopen exact local master.")
    bpy.context.preferences.filepaths.use_scripts_auto_execute=False
    if bpy.data.libraries or bpy.data.texts or len(bpy.data.scenes)!=1:
        raise ValueError("Only closed single-scene managed BLEND is supported.")
    if any(i.source!="VIEWER" and (not i.packed_file or i.library) for i in bpy.data.images):
        raise ValueError("External or unpacked image dependencies are not supported by this kernel.")
    scene=bpy.context.scene
    objects=list(scene.objects)
    if not objects or len(objects)>128 or any(o.type not in ("MESH","EMPTY","ARMATURE") for o in objects):
        raise ValueError("Only bounded mesh/armature scenes are supported.")
    raw={}; shape={}; transforms={}; basis={}; triangles=0; bones=0; maximum=0
    for o in objects:
        transforms[o.name]=trs(o)
        basis[o.name]=matrix(o.matrix_basis)
        shape[o.name]={"type":o.type,"data":o.data.name if o.data else None,
            "parent":o.parent.name if o.parent else None,"parentType":o.parent_type,
            "parentBone":o.parent_bone,"parentInverse":matrix(o.matrix_parent_inverse),
            "rotationMode":o.rotation_mode,"constraints":[(c.name,c.type) for c in o.constraints]}
        if o.type=="ARMATURE": bones+=len(o.data.bones)
        if o.type!="MESH": continue
        if o.data.shape_keys or any(m.type!="ARMATURE" for m in o.modifiers):
            raise ValueError("This initial transform kernel excludes morphs and non-armature modifiers.")
        if len(o.data.vertices)>300000: raise ValueError("Mesh exceeds the read-back budget.")
        o.data.calc_loop_triangles(); triangles+=len(o.data.loop_triangles)
        if triangles>150000: raise ValueError("Transform audit face budget exceeded.")
        weights=validator.weight_snapshot(o,keep_rows=False)
        maximum=max(maximum,weights[1])
        raw[o.name]={"mesh":validator.mesh_fingerprint(o,full=False),
            "weights":weights[-1],"groups":[g.name for g in o.vertex_groups],
            "modifiers":[(m.name,m.type,m.object.name if m.object else None) for m in o.modifiers],
            "objectMaterials":[(m.link,m.material.name if m.material else None) for m in o.material_slots]}
    if not triangles: raise ValueError("No model faces.")
    materials={m.name:validator.material_graph_snapshot(m,False) for m in sorted(bpy.data.materials,key=lambda m:m.name)}
    animation=validator.animation_fingerprint()["fingerprint"]
    protected={"mesh":raw,"materials":materials,"objects":shape,"animation":animation}
    return {"protected":stable(protected),"protectedFields":protected,
        "animation":animation,"transforms":transforms,"basis":basis,
        "triangles":triangles,"bones":bones,"maximumInfluences":maximum}

def run(cfg):
    root=Path.cwd().resolve();src=root/"source.blend";dst=root/"outputs"/"candidate.blend"
    glb=dst.with_suffix(".glb");req=root/"legacy-transform.json";legacy=root/"legacy-transform-report.json"
    if cfg["input"]!=str(src) or cfg["output"]!=str(dst) or sha(src)!=cfg["inputHash"]:
        raise ValueError("Exact managed source bytes changed.")
    name=cfg["object"]; change=cfg["transform"]
    before=opened(src)
    o=bpy.context.scene.objects.get(name)
    if not o or o.type!="MESH" or o.constraints or o.animation_data:
        raise ValueError("Select an exact mesh without independent animation or constraints.")
    if "rotationDegrees" in change and o.rotation_mode not in ("XYZ","XZY","YXZ","YZX","ZXY","ZYX"):
        raise ValueError("This transform requires an Euler-authored mesh.")
    if not any(not same(before["transforms"][name][key],value) for key,value in change.items()):
        raise ValueError("Requested local transform does not change the selected mesh.")
    if cfg["mode"]=="generate-part-transform":
        if any(p.exists() for p in (dst,glb,req,legacy)): raise ValueError("Private output already exists.")
        req.write_text(json.dumps({"input":str(src),"inputHash":cfg["inputHash"],"output":str(dst),
            "report":str(legacy),"transforms":{name:change}},allow_nan=False),encoding="utf-8")
        previous=sys.argv[:]
        try:
            sys.argv=["transform_assembly.py","--",str(req)]
            transform_assembly.main()
        finally: sys.argv=previous
    elif cfg["mode"]=="verify-part-transform":
        if sha(dst)!=cfg["blendSha256"] or sha(glb)!=cfg["glbSha256"]:
            raise ValueError("Stored private candidate changed.")
    else: raise ValueError("Unknown mode.")
    report=json.loads(legacy.read_text(encoding="utf-8"))
    if (report.get("inputHashes")!=[cfg["inputHash"]] or report.get("outputHash")!=sha(dst)
        or report.get("transforms")!={name:change} or report.get("autoexec")!="disabled-by-runner"
        or not all(report.get(k) is True for k in ("meshGeometryPreserved","materialGraphsPreserved","animationFingerprintPreserved"))):
        raise ValueError("Legacy operation proof differs from the exact source and candidate.")
    after=opened(dst)
    # JSON spellings of signed zero may differ after Blender saves; compare the
    # complete typed protected values rather than their text serialization.
    if before["protectedFields"]!=after["protectedFields"]:
        def changed(a,b,path="",out=None):
            if out is None:out=[]
            if len(out)>=20:return out
            if isinstance(a,dict) and isinstance(b,dict):
                for key in sorted(set(a)|set(b)):
                    if key not in a or key not in b:out.append(path+"/"+str(key))
                    elif a[key]!=b[key]:changed(a[key],b[key],path+"/"+str(key),out)
            elif a!=b:out.append(path)
            return out
        raise ValueError("Reopened candidate changed protected data fields: "+",".join(changed(before["protectedFields"],after["protectedFields"])))
    for object_name,old in before["transforms"].items():
        expected=old|change if object_name==name else old
        if any(not same(after["transforms"][object_name][k],v) for k,v in expected.items()):
            raise ValueError("Reopened local transform differs from requested or untouched data.")
        if object_name!=name and before["basis"][object_name]!=after["basis"][object_name]:
            raise ValueError("An unselected object's local basis changed.")
    if before["basis"][name]==after["basis"][name]:
        raise ValueError("Selected mesh local basis did not change.")
    if cfg["mode"]=="generate-part-transform":
        objects=list(bpy.context.scene.objects)
        bpy.ops.object.select_all(action="DESELECT")
        for obj in objects:
            obj.hide_set(False); obj.select_set(True)
            if obj.type=="ARMATURE":obj.data.pose_position="REST"
        bpy.context.view_layer.update()
        with temporary_armature_mesh_parents_for_gltf(objects):
            policy=export_glb_preserving_all_weights(str(glb),use_selection=True,
                    export_animations=False,export_skins=True,export_morph=False)
        if policy["adaptedCutoff"]!=0.0 or not glb.is_file():
            raise ValueError("Verified all-positive-weight preview export unavailable.")
    if sha(src)!=cfg["inputHash"] or sha(dst)!=report["outputHash"]:
        raise ValueError("Source or candidate changed during proof.")
    return {"format":1,"mode":cfg["mode"],"autoexec":"disabled","sourceHash":cfg["inputHash"],
        "blenderVersion":bpy.app.version_string,"blendSha256":sha(dst),"glbSha256":sha(glb),
        "protectedSha256":before["protected"],"animationFingerprint":before["animation"],
        "triangles":after["triangles"],"boneCount":after["bones"],"maximumInfluences":after["maximumInfluences"],
        "object":name,"transform":change,"previous":before["transforms"][name],"actual":after["transforms"][name],
        "reopened":True,"unchangedOtherObjects":True,"previewRestPoseOnly":True}

if __name__=="__main__":
    cfg=json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"));report=Path(cfg["report"])
    if report.parent!=Path.cwd().resolve():raise ValueError("Invalid private report path.")
    try:report.write_text(json.dumps(run(cfg),allow_nan=False),encoding="utf-8")
    except Exception as exc:
        report.write_text(json.dumps({"error":str(exc)}),encoding="utf-8")
        raise
