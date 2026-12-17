"""Generate read-only previews from disposable, checked Workbench copies."""
import hashlib
import json
import math
import shutil
import struct
import sys
from pathlib import Path

import bpy

sys.path.insert(0, str(Path(__file__).resolve().parent))

MAX_ROWS = 512
MAX_TRIS = 750000


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        while piece := f.read(1024 * 1024):
            h.update(piece)
    return h.hexdigest()


def label(value):
    return "".join(c for c in str(value) if c.isprintable())[:180]


def protect_preview_uv(path):
    """Use neutral materials if the native renderer cannot sample the exported set."""
    neutral = path.with_suffix(".neutral")
    with path.open("rb") as src:
        magic, version, total, json_size, chunk_type = struct.unpack("<4sIIII", src.read(20))
        if (magic, version, chunk_type) != (b"glTF", 2, 0x4E4F534A) or not 0 < json_size <= 16 * 1024 * 1024:
            raise ValueError("Invalid generated preview header.")
        if path.stat().st_size != total or total < 20 + json_size:
            raise ValueError("Invalid generated preview size.")
        doc = json.loads(src.read(json_size))
        materials = doc.get("materials", [])
        sockets = [tex for m in materials for tex in (
            m.get("pbrMetallicRoughness", {}).get("baseColorTexture"),
            m.get("pbrMetallicRoughness", {}).get("metallicRoughnessTexture"),
            m.get("normalTexture"), m.get("occlusionTexture"), m.get("emissiveTexture"),
        ) if tex is not None]
        if all(tex.get("texCoord", 0) == 0 for tex in sockets):
            return False
        # Keep every draw primitive, index, accessor, transform and BIN byte.
        # Suppress unsupported sampling rather than silently using the wrong UV.
        doc["materials"] = [
            {"doubleSided": m.get("doubleSided", False),
             "pbrMetallicRoughness": {"baseColorFactor": [0.64, 0.64, 0.64, 1],
                                      "metallicFactor": 0, "roughnessFactor": 0.8}}
            for m in materials
        ]
        for key in ("images", "textures", "samplers"):
            doc.pop(key, None)
        data = json.dumps(doc, separators=(",", ":"), allow_nan=False).encode("utf-8")
        data += b" " * (-len(data) % 4)
        with neutral.open("xb") as dst:
            dst.write(struct.pack("<4sIIII", magic, version, total - json_size + len(data), len(data), chunk_type))
            dst.write(data)
            shutil.copyfileobj(src, dst, 1024 * 1024)
    neutral.replace(path)
    return True


def inspect_and_preview(root, source_hash):
    if tuple(bpy.app.version[:2]) != (5, 3):
        raise ValueError("This Workbench requires Blender 5.3.")
    fmt = "fbx" if (root / "source.fbx").is_file() else "blend"
    raw = root / ("source." + fmt)
    out = root / "preview.glb"
    if digest(raw) != source_hash:
        raise ValueError("Source copy no longer matches the original hash.")
    if bpy.app.autoexec_fail:
        raise ValueError("The blank Blender session is not ready.")
    motion_path = root / "motion.json"
    motion_request = json.loads(motion_path.read_text(encoding="utf-8")) if motion_path.is_file() else None
    frame_path = root / "frame.json"
    request = json.loads(frame_path.read_text(encoding="utf-8")) if frame_path.is_file() else None
    if request is not None and fmt != "blend":
        raise ValueError("Frame preview currently requires a packed BLEND.")
    requested_choice = motion_request.get("fbxChoice") if motion_request is not None else None
    selector = None
    if requested_choice is not None:
        if fmt != "fbx" or not isinstance(requested_choice, dict) or not isinstance(requested_choice.get("binding"), dict):
            raise ValueError("A verified stack and layer are required for this exact FBX clip.")
        selector = tuple(requested_choice["binding"].get(key) for key in ("stackId", "layerId"))
        if any(type(value) is not int or not 0 < value <= 2**63 - 1 for value in selector):
            raise ValueError("A verified stack and layer are required for this exact FBX clip.")
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    if fmt == "blend":
        from preflight import inspect_closed
        decoded = root / "inspection.blend"
        facts = inspect_closed(raw, decoded)
        result = bpy.ops.wm.open_mainfile(filepath=str(decoded), load_ui=False, use_scripts=False)
        if "FINISHED" not in result:
            raise ValueError("Blender refused the checked inspection file.")
    else:
        from fbx import open_closed
        facts = open_closed(raw, root / "embedded-media", inspect_motion=True, motion_stack=selector)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    if bpy.data.libraries or bpy.data.cache_files or bpy.data.movieclips or bpy.data.sounds or bpy.data.volumes:
        raise ValueError("The opened scene references external data. Only self-contained BLENDs are supported.")
    for image in bpy.data.images:
        if image.source not in ("FILE", "GENERATED", "VIEWER") or (image.source == "FILE" and not image.packed_file):
            raise ValueError("The opened scene contains an unpacked image.")
    for text in bpy.data.texts:
        text.use_module = False

    for name in ("objects", "shape_keys", "materials", "node_groups", "scenes", "worlds"):
        for block in getattr(bpy.data, name):
            animation = getattr(block, "animation_data", None)
            if animation and animation.drivers:
                raise ValueError("An active driver unexpectedly survived the BLEND preflight.")

    scene = bpy.context.scene
    layer = bpy.context.view_layer
    objects = list(scene.objects)
    if len(objects) > 2048:
        raise ValueError("The active scene exceeds the 2,048-object workbench limit.")
    rigs = [o for o in objects if o.type == "ARMATURE"]
    all_meshes = [o for o in objects if o.type == "MESH"]
    visible = [o for o in all_meshes if o.name in layer.objects and o.visible_get(view_layer=layer)]
    if not visible or len(visible) > MAX_ROWS:
        raise ValueError("The active view layer needs 1–512 visible mesh objects.")
    actions = sorted(bpy.data.actions, key=lambda a: a.name)
    source_materials = sorted({m for o in all_meshes for m in o.data.materials if m}, key=lambda m: m.name)
    from pose import isolated_rig, binding, sample
    from motion import eligible_rig, frame_limits, fbx_binding, fbx_choice, multi_fbx_choices, write_clip
    rig = isolated_rig(rigs, scene)
    fbx_clip = fbx_slot = projected_choice = None
    eligible_choices = []
    if fmt == "blend":
        motion_ok = eligible_rig(rig, visible, scene)
    else:
        motion_ok = False
        choices = facts.pop("animationChoices")
        selected = facts.pop("selectedAnimation")
        fbx_slot, fbx_clip = fbx_binding(facts.pop("animationGraph"), rig, visible, actions, scene, label,
                                        projected=selected is not None)
        if motion_request is None:
            eligible_choices = multi_fbx_choices(choices, rig, visible, actions, scene, label)
        elif selected is not None and fbx_clip is not None:
            projected_choice = fbx_choice(selected, fbx_clip)
    clips = []
    slots = []
    for a in actions[:MAX_ROWS]:
        first, last = map(float, a.frame_range)
        if not math.isfinite(first) or not math.isfinite(last):
            raise ValueError("Source contains an invalid action range.")
        slot = binding(rig, a) if fmt == "blend" and rig is not None else fbx_slot
        slots.append(slot)
        clips.append({"name": label(a.name), "first": first, "last": last,
                      "sampleRig": label(rig.name) if fmt == "blend" and slot else None,
                      "playable": bool(fbx_clip or slot and motion_ok and frame_limits(a, scene.render.fps))})
    if motion_request is not None:
        if fmt == "fbx":
            # Pin the exact original, closed import, slot and timing across both
            # opens; do not select Blender's first action or an NLA substitute.
            if (fbx_clip is None or type(motion_request.get("actionIndex")) is not int
                    or motion_request["actionIndex"] != 0
                    or requested_choice != projected_choice
                    or (projected_choice is None and motion_request.get("actionName") != actions[0].name)
                    or (projected_choice is not None and "actionName" in motion_request)
                    or motion_request.get("fbxBinding") != {**fbx_clip, "frameRange": list(fbx_clip["frameRange"])}
                    or motion_request.get("fbxPreflight") != facts):
                raise ValueError("The exact FBX rig, action or closed source changed. Reopen the model.")
        return write_clip(root, raw, source_hash, scene, layer, rig, visible, actions,
                          slots, motion_request, facts, label, digest, fbx_clip, projected_choice)
    bones = []
    for obj in rigs:
        for bone in obj.data.bones:
            if len(bones) < MAX_ROWS:
                bones.append({"rig": label(obj.name), "name": label(bone.name),
                              "parent": label(bone.parent.name) if bone.parent else None})
        obj.data.pose_position = "REST"
    layer.update()
    sampled = None
    if request is not None:
        index, frame = request["actionIndex"], request["frame"]
        if type(index) is not int or not 0 <= index < len(slots) or slots[index] is None:
            raise ValueError("The clip has no supported, unambiguous armature slot.")
        sample(scene, layer, rig, actions[index], slots[index], frame)
        sampled = {"actionIndex": index, "frame": frame, "rig": label(rig.name)}
    deps = bpy.context.evaluated_depsgraph_get()
    preview_scene = bpy.data.scenes.new("Workbench rest-pose preview")
    triangles = 0
    kept = []
    evaluated = []
    for obj in visible:
        ev = obj.evaluated_get(deps)
        copy = bpy.data.meshes.new_from_object(ev, preserve_all_data_layers=True, depsgraph=deps)
        copy.calc_loop_triangles()
        count = len(copy.loop_triangles)
        if count == 0:
            bpy.data.meshes.remove(copy)
            continue
        triangles += count
        if triangles > MAX_TRIS:
            raise ValueError("Rest preview exceeds the 750,000-triangle viewer limit.")
        snapshot = bpy.data.objects.new(obj.name + " · preview", copy)
        preview_scene.collection.objects.link(snapshot)
        snapshot.matrix_world = ev.matrix_world.copy()
        kept.append((obj.name, count))
        evaluated.append((obj.name, copy))
    if not kept:
        raise ValueError("No visible mesh triangles are available.")
    taken = dict(kept)
    # List the original source objects, not generated preview objects.
    item_rows = [{"name": label(o.name), "kind": o.type, "triangles": taken.get(o.name, 0)}
                 for o in sorted(objects, key=lambda x: (x.name not in taken, x.type, x.name))[:MAX_ROWS]]
    mat_rows = [{"name": label(m.name),
                 "images": sorted({label(n.image.name) for n in m.node_tree.nodes
                                   if n.type == "TEX_IMAGE" and n.image})[:32]
                 if m.use_nodes and m.node_tree else []} for m in source_materials[:MAX_ROWS]]
    if fmt == "blend":
        from material_maps import inspect_maps
        # The evaluated polygon indices and layers are those sent to the
        # preview renderer. Unused source slots do not prove any map is used.
        audited = inspect_maps(source_materials[:MAX_ROWS], evaluated, label)
        for material, row in zip(source_materials, mat_rows):
            row["bindings"], row["bindingNote"] = audited[material]
    bpy.context.window.scene = preview_scene
    bpy.context.view_layer.update()
    result = bpy.ops.export_scene.gltf(
        filepath=str(out), export_format="GLB", use_selection=False, use_active_scene=True,
        export_animations=False, export_skins=False, export_morph=False,
        export_cameras=False, export_lights=False, export_apply=False,
        export_extras=False,
    )
    if "FINISHED" not in result or not out.is_file() or digest(raw) != source_hash:
        raise ValueError("Preview export failed or the exact source copy changed.")
    neutral = protect_preview_uv(out) if fmt == "blend" else False
    return {"schema": 1, "neutralPreview": neutral, "sourceSha256": source_hash, "previewSha256": digest(out), "triangles": triangles,
            "objectCount": len(objects), "visibleMeshes": len(kept), "materialCount": len(source_materials),
            "boneCount": sum(len(r.data.bones) for r in rigs), "actionCount": len(actions),
            "objects": item_rows, "materials": mat_rows, "bones": bones, "actions": clips, "preflight": facts,
            "blenderVersion": bpy.app.version_string, "scriptsDisabled": True, "restPose": sampled is None, "sampled": sampled,
            "sourceSaved": False, "sourceFormat": fmt,
            **({"fbxPlayback": fbx_clip} if fbx_clip else {}),
            **({"fbxChoices": eligible_choices} if eligible_choices else {})}


if __name__ == "__main__":
    root = Path.cwd()
    try:
        result = inspect_and_preview(root, sys.argv[-1])
    except Exception as e:
        with (root / "report.json").open("x", encoding="utf-8") as f:
            json.dump({"error": label(e) or "The source could not be inspected."}, f)
        raise
    with (root / "report.json").open("x", encoding="utf-8") as f:
        json.dump(result, f, allow_nan=False)
