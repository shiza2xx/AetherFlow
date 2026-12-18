"""Private, independent witnesses around the reviewed Blender 5.3.1 join."""
import hashlib
import json
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import bpy
from asset_working_copy import sha,canonical_hash
from rig_join_witness import read
from preservation_fingerprint import animation_fingerprint
import join_assembly

def run(conf,report):
    p=Path.cwd().resolve()
    src=p/"approved-rig.blend"
    blend=p/"outputs"/"joined-rig.blend"
    glb=blend.with_suffix(".glb")
    safe=(p/"legacy-worker.json")
    old_report=p/"legacy-worker-report.json"
    if str(src)!=conf["input"] or str(blend)!=conf["output"]:
        raise ValueError("Use the fixed private rig source and output.")
    inputs=conf["objects"]
    if not isinstance(inputs,list) or not 2<=len(inputs)<=16 or len(set(inputs))!=len(inputs):
        raise ValueError("Choose the exact complete 2–16 source mesh names.")
    if sha(src)!=conf["inputHash"]:
        raise ValueError("The native approved rig source changed.")
    before=read(src)
    initial_motion=animation_fingerprint()["fingerprint"]
    if before["names"]!=sorted(inputs):
        raise ValueError("Choose the exact complete source mesh set, with no other object.")
    if conf["mode"]=="generate-rigged-join":
        if blend.exists() or glb.exists() or safe.exists() or old_report.exists():
            raise ValueError("Rigged join requires fresh private worker files.")
        safe.write_text(json.dumps({"input":str(src),"inputHash":conf["inputHash"],"objects":inputs,
            "output":str(blend),"report":str(old_report)}),encoding="utf-8")
        prev=sys.argv[:]
        try:
            sys.argv=["join_assembly.py","--",str(safe)]
            join_assembly.main()
        finally:
            sys.argv=prev
    elif conf["mode"]=="verify-rigged-join":
        if str(blend)!=conf["output"] or sha(blend)!=conf["blendSha256"] or sha(glb)!=conf["glbSha256"]:
            raise ValueError("Saved native join bytes changed before read-back.")
    else: raise ValueError("Unexpected private rigged join mode.")
    old=json.loads(old_report.read_text(encoding="utf-8"))
    policy=old.get("weightExportPolicy",{})
    if (old.get("inputHashes")!=[conf["inputHash"]] or old.get("outputHash")!=sha(blend)
            or old.get("exportHash")!=sha(glb) or not old.get("faceLineageVerifiedAfterReopen")
            or not old.get("exportAllInfluences") or policy.get("adaptedCutoff")!=0. or
            policy.get("blenderVersion")!=bpy.app.version_string or not old.get("animationFingerprint")
            or old.get("autoexec")!="disabled-by-runner"):
        raise ValueError("The pinned Blender join proof does not match the managed files.")
    candidate=read(blend)
    if animation_fingerprint()["fingerprint"]!=initial_motion or old["animationFingerprint"]!=initial_motion:
        raise ValueError("The editable rig animation, actions, bindings or rest state changed.")
    preview=read(glb)
    for current in (candidate,preview):
        if current["meshCount"]!=1 or current["triangles"]!=before["triangles"] or current["materials"]!=before["materials"]:
            raise ValueError("The joined rig lost the exact surface or material bindings.")
    if before["raw"]!=candidate["raw"] or before["bones"]!=candidate["bones"]:
        raise ValueError("The editable BLEND changed source corner geometry, UV, normals, raw weights or rest rig.")
    if before["materialGraphs"]!=candidate["materialGraphs"]:
        raise ValueError("The editable BLEND changed a source material graph.")
    if before["mapBindings"]!=candidate["mapBindings"] or before["mapBindings"]!=preview["mapBindings"]:
        raise ValueError("Joined output changed packed Base Color, normal or PBR map role/UV binding.")
    if before["normalized"]!=preview["normalized"]:
        raise ValueError("The GLB round-trip changed exact positive-weight corner correspondence.")
    if sha(src)!=conf["inputHash"] or sha(blend)!=old["outputHash"] or sha(glb)!=old["exportHash"]:
        raise ValueError("The managed rig source or generated join changed during read-back.")
    return {"format":1,"mode":conf["mode"],"autoexec":"disabled","sourceHash":conf["inputHash"],
        "blenderVersion":bpy.app.version_string,"blendSha256":old["outputHash"],"glbSha256":old["exportHash"],
        "triangles":before["triangles"],"boneCount":len(before["bones"]),"objects":inputs,
        "minimumPositiveWeight":before["minimumPositive"],"maximumInfluences":before["maxInfluences"],"materialMapSha256":canonical_hash(before["mapBindings"]),
        "cornerWeightSha256":canonical_hash(sorted(before["normalized"].items())),
        "faceLineageSha256":canonical_hash(old["sourceFaceMap"]),"editableRestSha256":canonical_hash(before["bones"]),
        "animationFingerprint":old["animationFingerprint"],"faceLineageVerified":True,
        "blenderReopened":True,"allPositiveCornerWeightsVerified":True}

if __name__=="__main__":
    cfg=json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report=Path(cfg["report"])
    if report.parent!=Path.cwd().resolve():
        raise ValueError("Rigged join report is outside the private directory.")
    try:
        result=run(cfg,report)
        report.write_text(json.dumps(result,allow_nan=False),encoding="utf-8")
    except Exception as exc:
        report.write_text(json.dumps({"error":str(exc)}),encoding="utf-8")
        raise
