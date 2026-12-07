"""Generate and independently verify an approved, bind-pose character FBX."""
import hashlib
import json
import math
import sys
from pathlib import Path

import bpy

sys.path.insert(0, str(Path(__file__).resolve().parent))
import validate_workflow as validator
from export_candidate import choose_objects
from fbx import open_closed
from preflight import inspect_closed


def sha(path):
    h = hashlib.sha256()
    with Path(path).open("rb") as f:
        while piece := f.read(1024 * 1024):
            h.update(piece)
    return h.hexdigest()


def open_source(path):
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    if "FINISHED" not in bpy.ops.wm.open_mainfile(filepath=str(path), load_ui=False, use_scripts=False):
        raise ValueError("Blender refused the checked weight master.")
    if bpy.data.libraries or bpy.data.cache_files or bpy.data.movieclips or bpy.data.sounds or bpy.data.volumes:
        raise ValueError("The FBX master still has external scene dependencies.")
    for im in bpy.data.images:
        if im.source not in ("FILE", "GENERATED", "VIEWER") or (im.source == "FILE" and not im.packed_file):
            raise ValueError("The FBX master still has an unpacked image.")
    for group in ("objects", "shape_keys", "materials", "node_groups", "scenes", "worlds"):
        for o in getattr(bpy.data, group):
            data = getattr(o, "animation_data", None)
            if data and (data.drivers or data.action or data.nla_tracks):
                raise ValueError("This FBX profile accepts only an unanimated bind rig, not actions, NLA or drivers.")
    if bpy.data.actions:
        raise ValueError("Use the existing final GLB package for animated characters.")


def material_table(scene):
    return {m["name"]: m["pbrChannels"] or {} for mesh in scene["meshes"].values()
            for m in mesh.get("materialData", []) if m}


def equivalent_normal(old, new):
    # Blender's FBX importer inserts a disconnected/zero-strength tangent
    # fallback even when the approved input had no active normal connection.
    return old == new or (old and old.get("kind") == "unbound"
                          and new == {"kind": "normal-node", "space": "TANGENT", "strength": 0.0})


def run(cfg):
    root = Path.cwd().resolve()
    src, out = Path(cfg["input"]), Path(cfg["output"])
    sealed = root / "sealed-weight-master.blend"
    if src != root / "approved-weight-master.blend" or out != root / "outputs" / "character.fbx":
        raise ValueError("Expected private, fixed paths for the FBX conversion.")
    if sha(src) != cfg["inputHash"]:
        raise ValueError("The approved weight master did not match its stored hash.")
    if cfg["mode"] == "generate-final-fbx":
        facts = inspect_closed(src, sealed)
        open_source(sealed)
        sealed_hash = sha(sealed)
        objects = choose_objects([o for o in bpy.context.scene.objects if o.type in ("ARMATURE", "MESH")], False)
        rigs = [o for o in objects if o.type == "ARMATURE"]
        if len(rigs) != 1 or any(o.type == "MESH" and not any(m.type == "ARMATURE" and m.object == rigs[0]
                                                                for m in o.modifiers) for o in objects):
            raise ValueError("This FBX profile requires one armature and only meshes skinned to that rig.")
        rigs[0].data.pose_position = "REST"
        bpy.context.view_layer.update()
        if out.exists():
            raise ValueError("FBX staging destination is not empty.")
        status = bpy.ops.export_scene.fbx(
            filepath=str(out), use_selection=True, object_types={"ARMATURE", "MESH"},
            axis_forward="-Z", axis_up="Y", global_scale=1.0, apply_unit_scale=False,
            bake_space_transform=False, use_triangles=True, add_leaf_bones=False,
            bake_anim=False, path_mode="COPY", embed_textures=True, use_custom_props=False)
        if "FINISHED" not in status or not out.is_file() or sha(sealed) != sealed_hash:
            raise ValueError("Blender did not produce the expected unanimated FBX.")
        result = {"outputHash": sha(out), "sealedHash": sealed_hash,
                  "disabledDriverLists": facts["driverListsDisabled"]}
    elif cfg["mode"] == "verify-final-fbx":
        out_hash = cfg["outputHash"]
        if sha(out) != out_hash or sha(sealed) != cfg["sealedHash"]:
            raise ValueError("FBX staging bytes changed before verification.")
        original_load = validator.load
        facts = {}

        def load_generated(path):
            path = Path(path)
            if path == out:
                facts.update(open_closed(out, root / "fbx-embedded-reimport"))
            elif path == sealed:
                open_source(sealed)
            else:
                raise ValueError("Unexpected independent FBX audit source.")

        validator.load = load_generated
        try:
            a = validator.scene_snapshot(str(sealed), False, False, "final-source")
            b = validator.scene_snapshot(str(out), False, False, "final-fbx-output")
        finally:
            validator.load = original_load
        if a["meshes"].keys() != b["meshes"].keys() or not a["meshes"]:
            raise ValueError("FBX changed the set of skinned mesh names.")
        for n in a["meshes"]:
            if a["meshes"][n].get("armatureObjects") != b["meshes"][n].get("armatureObjects"):
                raise ValueError("FBX changed the skin binding for " + n)
        if a["actions"] or b["actions"]:
            raise ValueError("Unexpected animation clip in a bind-pose export.")
        winding = {}
        matched = validator.triangle_correspondence(
            a["polygons"], b["triangles"], normal_tolerance=0.002, check_winding=True,
            oriented_triangles=a["orientedTriangles"], winding_stats=winding, return_mapping=False)
        rest = validator.verify_exported_animation(a, b, "fbx")
        rest_delta = max((x["maxAbsBasisAdjustedComponentDelta"] for x in rest["restTransforms"]), default=0.0)
        if not math.isfinite(rest_delta) or rest_delta > 0.002:
            raise ValueError("FBX changed a rig rest transform.")
        before, after = material_table(a), material_table(b)
        if not before or before.keys() != after.keys():
            raise ValueError("FBX changed the set of face-used materials.")
        differences = []
        verified_maps = []
        for name, old in sorted(before.items()):
            new = after[name]
            if old.get("albedo") != new.get("albedo") or not equivalent_normal(old.get("normal"), new.get("normal")):
                raise ValueError("FBX reimport changed base color or normal map for " + name)
            verified_maps.append({"material": name, "baseColor": old.get("albedo", {}).get("kind"),
                                  "normal": old.get("normal", {}).get("kind")})
            for channel in ("roughness", "metallic"):
                if old.get(channel) != new.get(channel):
                    differences.append({"material": name, "channel": channel})
        if sha(out) != out_hash or sha(sealed) != cfg["sealedHash"]:
            raise ValueError("Independent FBX inspection changed the staged bytes.")
        result = {"profile": "bind-pose-skin", "outputHash": out_hash,
                  "sourceSaved": False, "blenderReimported": True, "unityImportVerified": False,
                  "triangles": matched, "sourceTriangleCount": len(a["orientedTriangles"]),
                  "cornerPositionsUvsNormalsMaterialsAndWeightsVerified": True, "winding": winding,
                  "bones": b["boneCount"], "armatures": rest["armatures"], "maxRestTransformDelta": rest_delta,
                  "clips": 0, "sourceMeshes": sorted(a["meshes"]), "materials": verified_maps,
                  "fbxMaterialLimitations": differences, "embeddedImages": facts.get("packedFileImages", 0),
                  "axisForward": "-Z", "axisUp": "Y", "globalScale": 1.0,
                  "disabledDriverLists": cfg["disabledDriverLists"]}
    else:
        raise ValueError("Unknown FBX preparation mode.")
    if sha(src) != cfg["inputHash"]:
        raise ValueError("The exact source copy was modified.")
    return result


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"])
    try:
        payload = run(cfg)
        result = {"format": 1, "mode": cfg["mode"], "autoexec": "disabled",
                  "blenderVersion": bpy.app.version_string, "sourceHash": cfg["inputHash"], **payload}
    except Exception as error:
        with report.open("x", encoding="utf-8") as handle:
            json.dump({"error": str(error)}, handle)
        raise
    with report.open("x", encoding="utf-8") as handle:
        json.dump(result, handle, allow_nan=False)
