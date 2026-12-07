"""Reopen the returned FBX and the restored BLEND independently of the swap."""
import hashlib
import json
import math
from pathlib import Path
import sys

import bpy
from mathutils import Matrix

sys.path.insert(0, str(Path(__file__).resolve().parent))
from guided_surface_tools import group_surface_signature, load_objects, rig_signature
from preservation_fingerprint import material_graph_snapshot

WEIGHT_TOLERANCE = 0.0001


def sha(path):
    with open(path, "rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read_blend(path):
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.ops.wm.open_mainfile(filepath=str(path), load_ui=False)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.context.view_layer.update()
    return list(bpy.context.scene.objects)


def active_materials(meshes):
    found = set()
    for obj in meshes:
        for face in obj.data.polygons:
            if face.material_index >= len(obj.data.materials) or not obj.data.materials[face.material_index]:
                raise ValueError(f"{obj.name} has an untextured, unassigned surface in the saved baseline/candidate.")
            found.add(obj.data.materials[face.material_index])
    fingerprints = set()
    for item in found:
        snapshot = material_graph_snapshot(item, False)
        snapshot.pop("name", None)
        for node in snapshot["nodes"]:
            image = node.get("image")
            if image:
                image.pop("name", None)
                if image.get("payloadSHA256") and not image.get("packed"):
                    raise ValueError("A restored material has an unpacked image dependency.")
        fingerprints.add(hashlib.sha256(json.dumps(snapshot, sort_keys=True).encode()).hexdigest())
    return fingerprints


def inspect_skin(objects):
    rigs = [obj for obj in objects if obj.type == "ARMATURE"]
    meshes = [obj for obj in objects if obj.type == "MESH"]
    if len(rigs) != 1 or not meshes or any(obj.type not in ("MESH", "ARMATURE", "EMPTY") for obj in objects):
        raise ValueError("Expected one armature with bound mesh objects, plus optional hierarchy empties.")
    armature = rigs[0]
    bones = {bone.name for bone in armature.data.bones}
    deform = {bone.name for bone in armature.data.bones if bone.use_deform}
    if not deform or len(bones) > 1024:
        raise ValueError("The rig has no valid deform skeleton or exceeds the supported bone count.")
    triangles = 0
    vertices = 0
    max_influences = 0
    max_weight_error = 0.0
    details = []
    geometry = hashlib.sha256()
    for obj in sorted(meshes, key=lambda o: o.name):
        mods = list(obj.modifiers)
        mesh = obj.data
        if (len(mods) != 1 or mods[0].type != "ARMATURE" or mods[0].object != armature
                or not mods[0].use_vertex_groups or mesh.shape_keys
                or not mesh.polygons or any(len(face.vertices) != 3 for face in mesh.polygons)):
            raise ValueError(f"{obj.name}: unsupported hierarchy, shape keys, non-triangle mesh or missing skin binding.")
        groups = [g.name for g in obj.vertex_groups]
        weighted_bones = set()
        weighted_vertices = 0
        for v in mesh.vertices:
            used = []
            for item in v.groups:
                weight = float(item.weight)
                if not math.isfinite(weight) or not 0 <= weight <= 1 or item.group >= len(groups):
                    raise ValueError(f"{obj.name}: invalid weight at vertex {v.index}.")
                if weight > 0:
                    name = groups[item.group]
                    if name not in deform:
                        raise ValueError(f"{obj.name}: positive weight targets a missing or non-deform bone.")
                    weighted_bones.add(name)
                    used.append(weight)
            error = abs(sum(used) - 1.0)
            if not used or error > WEIGHT_TOLERANCE:
                raise ValueError(f"{obj.name}: unbound or non-normalized weights at vertex {v.index}.")
            weighted_vertices += 1
            max_weight_error = max(max_weight_error, error)
            max_influences = max(max_influences, len(used))
        geometry.update(json.dumps([obj.name, [list(v.co) for v in mesh.vertices],
                                    [list(f.vertices) for f in mesh.polygons]],
                                   separators=(",", ":"), allow_nan=False).encode())
        details.append({"mesh": obj.name, "triangles": len(mesh.polygons), "weightedVertices": weighted_vertices,
                        "deformBonesUsed": sorted(weighted_bones)})
        triangles += len(mesh.polygons)
        vertices += len(mesh.vertices)
    return {
        "armature": armature.name, "bones": len(bones), "deformBones": len(deform),
        "vertices": vertices, "triangles": triangles, "maxInfluences": max_influences,
        "maxWeightError": max_weight_error, "weightTolerance": WEIGHT_TOLERANCE,
        "localGeometryHash": geometry.hexdigest(), "rigCoreHash": rig_signature(objects, include_world=False),
        "meshes": details, "actions": len(bpy.data.actions),
    }


def transforms(objects):
    return {o.name: (o.parent.name if o.parent else None, o.matrix_world.copy()) for o in objects}


def main(cfg):
    files = {k: Path(cfg[k]).resolve() for k in ("return", "baseline", "restored")}
    if len({*files.values(), Path(cfg["preview"]).resolve(), Path(cfg["report"]).resolve()}) != 5:
        raise ValueError("Inputs and output paths must be distinct.")
    if any(sha(p) != cfg["hashes"][k] for k, p in files.items()):
        raise ValueError("Rig audit received a changed input.")
    baseline = read_blend(files["baseline"])
    source_materials = active_materials([o for o in baseline if o.type == "MESH"])
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    before_objects = load_objects(bpy, files["return"])
    before = inspect_skin(before_objects)
    before_transforms = transforms(before_objects)
    restored = read_blend(files["restored"])
    after = inspect_skin(restored)
    if before != after or before["rigCoreHash"] != cfg["rigCoreHash"]:
        raise ValueError("Reopened BLEND changed the returned geometry, skeleton, weights or animation data.")
    after_transforms = transforms(restored)
    alignment = cfg["alignment"]
    matrix = Matrix(alignment["matrix"])
    root = alignment["staticParent"]
    if alignment["rotationGuessed"] or (set(after_transforms) - set(before_transforms) != ({root} if alignment["applied"] else set())):
        raise ValueError("Reopened rig hierarchy has an unverified alignment.")
    if set(before_transforms) - set(after_transforms):
        raise ValueError("A returned rig object disappeared after saving.")
    for name, (old_parent, old_world) in before_transforms.items():
        new_parent, new_world = after_transforms[name]
        want_parent = root if old_parent is None and alignment["applied"] else old_parent
        want_world = matrix @ old_world if alignment["applied"] else old_world
        if new_parent != want_parent or any(abs(new_world[i][j]-want_world[i][j]) > 0.00002
                for i in range(4) for j in range(4)):
            raise ValueError(f"{name}: reopened world transform changed beyond the verified root alignment.")
    meshes = [o for o in restored if o.type == "MESH"]
    if {o.name: group_surface_signature(o) for o in meshes} != cfg["restoredSurfaceHashes"]:
        raise ValueError("Saved rig UVs, corner normals or material assignments failed the reopen check.")
    if active_materials(meshes) != source_materials:
        raise ValueError("Saved rig uses different shader graphs or image payloads than its frozen baseline.")
    if after["triangles"] != cfg["triangles"]:
        raise ValueError("Saved rig does not have the full triangle count.")
    preview = Path(cfg["preview"]).resolve()
    if preview.exists():
        raise ValueError("Preview path already exists.")
    bpy.ops.object.select_all(action="DESELECT")
    for obj in restored:
        obj.hide_set(False)
        obj.select_set(True)
        if obj.type == "ARMATURE":
            obj.data.pose_position = "REST"
    bpy.context.view_layer.update()
    result = bpy.ops.export_scene.gltf(
        filepath=str(preview), export_format="GLB", use_selection=True,
        export_animations=False, export_skins=True, export_all_influences=True, export_morph=False,
    )
    if "FINISHED" not in result or not preview.is_file() or any(
        sha(p) != cfg["hashes"][k] for k, p in files.items()
    ):
        raise ValueError("Could not produce a rest-pose preview of the exact restored rig.")
    return {"schemaVersion": 1, "blenderVersion": bpy.app.version_string, "autoexec": "disabled", **after,
           "hashes": cfg["hashes"], "previewHash": sha(preview), "reopenedRig": True,
           "rigCorePreserved": True, "surfaceAttributesReopened": True, "frozenMaterialsVerified": True,
           "previewIsRestPose": True, "deformationQualityVerified": False}


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"]).resolve()
    if report.exists():
        raise ValueError("Rig audit report already exists.")
    try:
        result = main(cfg)
    except Exception as error:
        with report.open("x", encoding="utf-8") as handle:
            json.dump({"error": str(error)}, handle)
        raise
    with report.open("x", encoding="utf-8") as handle:
        json.dump(result, handle, allow_nan=False)
