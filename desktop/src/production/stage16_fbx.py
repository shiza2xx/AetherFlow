"""Generate and independently verify an approved character FBX."""
from array import array
import hashlib
import json
import math
import sys
from pathlib import Path

import bpy
from mathutils import Matrix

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


def open_source(path, animated):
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
            if not data:
                continue
            if data.drivers or data.nla_tracks or (data.action and not (
                    animated and group == "objects" and o.type == "ARMATURE")):
                raise ValueError("This FBX profile accepts rig actions, not NLA, drivers or other animated data.")
    if not animated and bpy.data.actions:
        raise ValueError("An unanimated FBX must not silently omit source actions.")


def rig_only():
    rigs = [o for o in bpy.context.scene.objects if o.type == "ARMATURE"]
    if len(rigs) != 1:
        raise ValueError("Animated FBX requires exactly one armature.")
    return rigs[0]


def fps(scene):
    return float(scene.render.fps) / float(scene.render.fps_base)


def clip_slots(rig, rows, imported=False):
    if not rows:
        raise ValueError("Animated FBX must have approved clips.")
    found = []
    for row in rows:
        frames = row.get("frames")
        action_name = row.get("action")
        if (row.get("object") != rig.name or not isinstance(action_name, str)
                or not action_name or "|" in action_name or "|" in rig.name
                or not isinstance(frames, list) or not frames
                or any(not isinstance(f, (int, float)) or not math.isfinite(f) or int(f) != f for f in frames)
                or any(b != a + 1 for a, b in zip(frames, frames[1:]))
                or not isinstance(row.get("fps"), (int, float)) or row["fps"] <= 0):
            raise ValueError("The approved clips must be unambiguous single-rig integer-frame bakes.")
        expected = f"{rig.name}|{rig.name}|{action_name}" if imported else action_name
        action = bpy.data.actions.get(expected)
        if not action or len(action.slots) != 1 or action.slots[0].target_id_type != "OBJECT":
            raise ValueError("FBX action or rig binding is missing or ambiguous: " + action_name)
        slot = action.slots[0]
        if not imported and slot.identifier != row.get("slot"):
            raise ValueError("The approved source action slot changed: " + action_name)
        start, end = map(float, action.frame_range)
        scene_fps = fps(bpy.context.scene)
        if abs(row["fps"] - scene_fps) > 0.0001:
            raise ValueError("FBX changed the clip frame rate: " + action_name)
        if (not imported and (abs(start - frames[0]) > 1e-4 or abs(end - frames[-1]) > 1e-4)
                or abs((end - start) - (frames[-1] - frames[0])) > 1e-4):
            raise ValueError("The approved clip range differs from the FBX action range: " + action_name)
        if not imported:
            curves = [curve for layer in action.layers for strip in layer.strips
                      for bag in strip.channelbags for curve in bag.fcurves]
            if not curves or any(not c.data_path.startswith("pose.bones[") for c in curves):
                raise ValueError("FBX profile supports skeletal clips, not object/material animations: " + action_name)
        found.append((row, action, slot, start))
    if len({a.name for _, a, _, _ in found}) != len(found):
        raise ValueError("Approved FBX actions are not uniquely identified.")
    if imported and {a.name for a in bpy.data.actions} != {a.name for _, a, _, _ in found}:
        raise ValueError("The FBX reimport has unexpected or additional clips.")
    return found


def reset_pose(rig):
    data = rig.animation_data_create()
    data.action = None
    data.use_nla = False
    for bone in rig.pose.bones:
        bone.matrix_basis = Matrix.Identity(4)
    bpy.context.view_layer.update()
    return data


def sample_motion(rig, clips):
    result = []
    scene = bpy.context.scene
    names = sorted(rig.pose.bones.keys())
    if not names or sum(len(row["frames"]) for row, *_ in clips) * len(names) > 400_000:
        raise ValueError("FBX verification exceeds the bounded bone-frame sample count.")
    rig.data.pose_position = "POSE"
    for row, action, slot, start in clips:
        data = reset_pose(rig)
        data.action = action
        data.action_slot = slot
        poses = array("f")
        for frame in row["frames"]:
            observed = start + (frame - row["frames"][0])
            whole = math.floor(observed)
            scene.frame_set(whole, subframe=observed-whole)
            bpy.context.view_layer.update()
            evaluated = rig.evaluated_get(bpy.context.evaluated_depsgraph_get())
            for name in names:
                bone = evaluated.pose.bones[name]
                # FBX import compensates axis convention. Compare the same
                # Blender scene basis, as a transform relative to bind rest.
                rest = (evaluated.matrix_world @ bone.bone.matrix_local).inverted_safe()
                delta = rest @ (evaluated.matrix_world @ bone.matrix)
                for vector in delta:
                    poses.extend(vector)
        if not all(math.isfinite(x) for x in poses):
            raise ValueError("Non-finite sampled bone pose.")
        result.append((row["action"], start, len(row["frames"]), poses))
    reset_pose(rig)
    rig.data.pose_position = "REST"
    bpy.context.view_layer.update()
    return names, result


def compare_motion(a, b):
    names, source = a
    candidate_names, candidate = b
    if names != candidate_names or len(source) != len(candidate):
        raise ValueError("FBX changed the animated skeleton or clip set.")
    evidence = []
    for left, right in zip(source, candidate):
        action, start, count, poses = left
        actual, output_start, output_count, output_poses = right
        if action != actual or count != output_count or len(poses) != len(output_poses):
            raise ValueError("FBX changed sampled clip coverage.")
        maximum = max((abs(a - b) for a, b in zip(poses, output_poses)), default=0.0)
        if maximum > 0.002:
            raise ValueError(f"FBX pose differs from the source for {action}: sampled matrix delta {maximum:.6f}.")
        evidence.append({"action": action, "sourceStart": start, "reimportStart": output_start,
                         "frames": count, "maxPoseDelta": maximum})
    return evidence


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
    motion = cfg.get("motion", [])
    animated = bool(motion)
    if len(motion) > 64:
        raise ValueError("Too many approved FBX clips.")
    if src != root / "approved-weight-master.blend" or out != root / "outputs" / "character.fbx":
        raise ValueError("Expected private, fixed paths for the FBX conversion.")
    if sha(src) != cfg["inputHash"]:
        raise ValueError("The approved weight master did not match its stored hash.")
    if cfg["mode"] == "generate-final-fbx":
        facts = inspect_closed(src, sealed)
        open_source(sealed, animated)
        if animated and facts["driverListsDisabled"]:
            raise ValueError("FBX would omit active drivers. Use the approved GLB or editable BLEND.")
        sealed_hash = sha(sealed)
        objects = choose_objects([o for o in bpy.context.scene.objects if o.type in ("ARMATURE", "MESH")], False)
        rigs = [o for o in objects if o.type == "ARMATURE"]
        if len(rigs) != 1 or any(o.type == "MESH" and not any(m.type == "ARMATURE" and m.object == rigs[0]
                                                                for m in o.modifiers) for o in objects):
            raise ValueError("This FBX profile requires one armature and only meshes skinned to that rig.")
        if animated:
            selected = clip_slots(rigs[0], motion)
            export_names = {a.name for _, a, _, _ in selected}
            reset_pose(rigs[0])
            for action in list(bpy.data.actions):
                if action.name not in export_names:
                    bpy.data.actions.remove(action)
        rigs[0].data.pose_position = "POSE" if animated else "REST"
        bpy.context.view_layer.update()
        if out.exists():
            raise ValueError("FBX staging destination is not empty.")
        status = bpy.ops.export_scene.fbx(
            filepath=str(out), use_selection=True, object_types={"ARMATURE", "MESH"},
            axis_forward="-Z", axis_up="Y", global_scale=1.0, apply_unit_scale=False,
            bake_space_transform=False, use_triangles=True, add_leaf_bones=False,
            bake_anim=animated, bake_anim_use_all_actions=animated, bake_anim_use_nla_strips=False,
            bake_anim_force_startend_keying=True, bake_anim_step=1.0, bake_anim_simplify_factor=0.0,
            path_mode="COPY", embed_textures=True, use_custom_props=False)
        if "FINISHED" not in status or not out.is_file() or sha(sealed) != sealed_hash:
            raise ValueError("Blender did not produce the expected FBX.")
        result = {"outputHash": sha(out), "sealedHash": sealed_hash,
                  "disabledDriverLists": facts["driverListsDisabled"]}
    elif cfg["mode"] == "verify-final-fbx":
        out_hash = cfg["outputHash"]
        if sha(out) != out_hash or sha(sealed) != cfg["sealedHash"]:
            raise ValueError("FBX staging bytes changed before verification.")
        original_load = validator.load
        facts = {}
        samples = {}

        def load_generated(path):
            path = Path(path)
            if path == out:
                facts.update(open_closed(out, root / "fbx-embedded-reimport"))
            elif path == sealed:
                open_source(sealed, animated)
            else:
                raise ValueError("Unexpected independent FBX audit source.")
            if animated:
                rig = rig_only()
                samples[path] = sample_motion(rig, clip_slots(rig, motion, imported=path == out))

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
        if not animated and (a["actions"] or b["actions"]):
            raise ValueError("Unexpected animation clip in a bind-pose export.")
        coverage = compare_motion(samples[sealed], samples[out]) if animated else []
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
        result = {"profile": "baked-action-skin" if animated else "bind-pose-skin", "outputHash": out_hash,
                  "sourceSaved": False, "blenderReimported": True, "unityImportVerified": False,
                  "triangles": matched, "sourceTriangleCount": len(a["orientedTriangles"]),
                  "cornerPositionsUvsNormalsMaterialsAndWeightsVerified": True, "winding": winding,
                  "bones": b["boneCount"], "armatures": rest["armatures"], "maxRestTransformDelta": rest_delta,
                  "clips": len(coverage), "sampledFrames": sum(c["frames"] for c in coverage),
                  "clipCoverage": coverage, "sourceMeshes": sorted(a["meshes"]), "materials": verified_maps,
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
