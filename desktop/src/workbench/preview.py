"""Generate an audited rest-pose preview from a disposable, validated BLEND copy."""
import hashlib
import json
import math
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
        facts = open_closed(raw, root / "embedded-media")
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
    clips = []
    for a in actions[:MAX_ROWS]:
        first, last = map(float, a.frame_range)
        if not math.isfinite(first) or not math.isfinite(last):
            raise ValueError("Source contains an invalid action range.")
        clips.append({"name": label(a.name), "first": first, "last": last})
    bones = []
    for rig in rigs:
        for bone in rig.data.bones:
            if len(bones) < MAX_ROWS:
                bones.append({"rig": label(rig.name), "name": label(bone.name),
                              "parent": label(bone.parent.name) if bone.parent else None})
        rig.data.pose_position = "REST"
    layer.update()
    deps = bpy.context.evaluated_depsgraph_get()
    preview_scene = bpy.data.scenes.new("Workbench rest-pose preview")
    triangles = 0
    kept = []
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
    return {"schema": 1, "sourceSha256": source_hash, "previewSha256": digest(out), "triangles": triangles,
            "objectCount": len(objects), "visibleMeshes": len(kept), "materialCount": len(source_materials),
            "boneCount": sum(len(r.data.bones) for r in rigs), "actionCount": len(actions),
            "objects": item_rows, "materials": mat_rows, "bones": bones, "actions": clips, "preflight": facts,
            "blenderVersion": bpy.app.version_string, "scriptsDisabled": True, "restPose": True,
            "sourceSaved": False, "sourceFormat": fmt}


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
