"""One exact checked action, baked once to a temporary single-clip GLB."""
import hashlib
import math
import struct
import sys
from array import array

import bpy


def eligible_rig(rig, meshes, scene):
    if rig is None or not meshes or not 1 <= len(rig.data.bones) <= 256:
        return False
    # The bundled exporter computes seconds from fps * fps_base. Allow
    # integer rates only, so the authored Blender time is not silently retimed.
    if scene.render.fps_base != 1 or not 1 <= scene.render.fps <= 120:
        return False
    if rig.constraints or any(b.constraints for b in rig.pose.bones):
        return False
    deform = {b.name for b in rig.data.bones if b.use_deform}
    for obj in meshes:
        mods = [m for m in obj.modifiers if m.show_render or m.show_viewport]
        if (obj.constraints or len(mods) != 1 or mods[0].type != "ARMATURE"
                or mods[0].object != rig or not mods[0].show_render or not mods[0].show_viewport
                or mods[0].use_bone_envelopes
                or not mods[0].use_vertex_groups or mods[0].vertex_group):
            return False
        groups = {g.index for g in obj.vertex_groups if g.name in deform}
        if len(obj.data.vertices) > 240000 or any(
                not 1 <= sum(g.group in groups and g.weight > 0 for g in v.groups) <= 4
                for v in obj.data.vertices):
            return False
    return True


def frame_limits(action, fps):
    first, last = map(float, action.frame_range)
    start, stop = math.ceil(first), math.floor(last)
    # Frames stored by Blender's scene range cannot start below zero.
    duration = (stop - start) / fps
    return (start, stop) if start >= 0 and stop - start <= 3600 and 0.05 <= duration <= 120 else None


def fbx_geometry(rig, meshes, scene, label):
    if (sum(len(o.data.vertices) for o in meshes) > 240000 or not eligible_rig(rig, meshes, scene)
            or bpy.data.shape_keys
            or any(not name or name != label(name) or len(name) > 96
                   for name in [rig.name, *(o.name for o in meshes)])):
        return None

    # Compare the actual imported rest mesh tables on the two independent
    # opens, not just a name or a total. This is local proof, not a file export.
    h = hashlib.sha256(b"AetherFlow FBX playback source geometry 1\0")

    def text(value):
        payload = value.encode("utf-8")
        h.update(struct.pack("<I", len(payload)))
        h.update(payload)

    def table(collection, prop, fmt, width):
        values = array(fmt, [0]) * (len(collection) * width)
        collection.foreach_get(prop, values)
        if sys.byteorder != "little":
            values.byteswap()
        h.update(struct.pack("<I", len(values)))
        h.update(values)

    triangles = 0
    for o in sorted(meshes, key=lambda o: o.name):
        m = o.data
        m.calc_loop_triangles()
        triangles += len(m.loop_triangles)
        if (not m.loop_triangles or triangles > 240000
                or len(m.loops) > 720000 or len(m.uv_layers) > 1):
            return None
        text(o.name)
        table(m.vertices, "co", "f", 3)
        table(m.loops, "vertex_index", "i", 1)
        table(m.polygons, "loop_total", "i", 1)
        table(m.polygons, "material_index", "i", 1)
        h.update(struct.pack("<I", len(m.uv_layers)))
        for uv in m.uv_layers:
            text(uv.name)
            table(uv.uv, "vector", "f", 2)

    return h.hexdigest()


def fbx_binding(graph, rig, meshes, actions, scene, label, *, projected=False):
    """Bind an admitted raw take to Blender's actual sole rig action."""
    from pose import binding
    if not graph or rig is None or len(actions) != 1 or not 1 <= scene.render.fps <= 120:
        return None, None
    action = actions[0]
    slot = binding(rig, action, exact_active_only=True)
    bounds = frame_limits(action, scene.render.fps)
    if (slot is None or bounds is None or tuple(action.frame_range) != bounds
            or not slot.identifier or slot.identifier != label(slot.identifier) or len(slot.identifier) > 96
            or not projected and (not action.name or action.name != label(action.name) or len(action.name) > 96)):
        return None, None
    geometry = fbx_geometry(rig, meshes, scene, label)
    if geometry is None:
        return None, None
    return slot, {**graph, "rig": rig.name, "slot": slot.identifier,
                  "fps": scene.render.fps, "frameRange": bounds, "geometrySha256": geometry}


def fbx_choice(raw, binding):
    return {"caption": raw["caption"], "tickRange": list(raw["tickRange"]),
            "binding": {**binding, "frameRange": list(binding["frameRange"])}}


def multi_fbx_choices(rows, rig, meshes, actions, scene, label):
    """Publish bounded exact raw selectors, never a name-to-Action match."""
    from fbx import FBX_V7_TICKS
    from pose import LIMIT
    if not rows or len(actions) != len(rows):
        return []
    geometry = fbx_geometry(rig, meshes, scene, label)
    if geometry is None:
        return []
    fps = scene.render.fps
    imported_ranges = []
    slot_ids = set()
    for action in actions:
        if len(action.slots) != 1 or action.slots[0].target_id_type != "OBJECT":
            return []
        timing = frame_limits(action, fps)
        if timing is None or tuple(action.frame_range) != timing:
            return []
        imported_ranges.append(timing)
        slot_ids.add(action.slots[0].identifier)
    if len(slot_ids) != 1:
        return []
    slot, = slot_ids
    if not slot or slot != label(slot) or len(slot) > 96:
        return []
    expected_ranges, choices = [], []
    for raw in rows:
        lo, hi = (tick * fps for tick in raw["tickRange"])
        # Supported exact stock time mapping: one imported start-offset frame.
        if lo % FBX_V7_TICKS or hi % FBX_V7_TICKS:
            return []
        timing = lo // FBX_V7_TICKS + 1, hi // FBX_V7_TICKS + 1
        span = timing[1] - timing[0]
        if timing[1] > LIMIT or span > 3600 or not 0.05 <= span / fps <= 120.:
            return []
        expected_ranges.append(timing)
        binding = {k: raw[k] for k in ("stackId", "layerId")}
        binding.update(rig=rig.name, slot=slot, fps=fps, frameRange=timing, geometrySha256=geometry)
        choices.append(fbx_choice(raw, binding))
    # This is an unordered coverage check only. No imported action, order,
    # caption or coincident frame range is used to select a take.
    return choices if sorted(expected_ranges) == sorted(imported_ranges) else []


def write_clip(root, raw, expected, scene, layer, rig, meshes, actions, slots, request, facts, label, digest,
               fbx_binding=None, projected_choice=None):
    from pose import sample
    index = request["actionIndex"]
    if type(index) is not int or not 0 <= index < len(slots) or slots[index] is None:
        raise ValueError("The clip has no supported, unambiguous armature slot.")
    action = actions[index]
    fps = scene.render.fps
    if not eligible_rig(rig, meshes, scene):
        raise ValueError("Playback requires a single supported skinned rig and an integer scene frame rate.")
    bounds = frame_limits(action, fps)
    if bounds is None or tuple(request["frameRange"]) != bounds:
        raise ValueError("This clip's exact integer range cannot be played.")
    start, stop = bounds
    sample(scene, layer, rig, action, slots[index], start)
    scene.frame_start = start
    scene.frame_end = stop
    if (scene.frame_start, scene.frame_end) != bounds:
        raise ValueError("Blender refused this playback range.")
    chosen = set(meshes)
    chosen.add(rig)
    for o in layer.objects:
        o.select_set(o in chosen, view_layer=layer)
    layer.objects.active = rig
    out = root / "motion-preview.glb"
    name = (label(action.name)[:96] if projected_choice is None
            else f"FBX clip #{fbx_binding['stackId']:x}")
    # Active actions is intentionally not ACTIONS, NLA_TRACKS or SCENE.
    # No cameras, lights, morphs, user extras, or scene links are published.
    result = bpy.ops.export_scene.gltf(
        filepath=str(out), export_format="GLB",
        use_active_scene=True, use_selection=True, use_visible=True,
        export_animation_mode="ACTIVE_ACTIONS", export_nla_strips_merged_animation_name=name,
        export_frame_range=True, export_anim_slide_to_zero=True, export_frame_step=1,
        export_force_sampling=True, export_animations=True,
        export_skins=True, export_morph=False, export_all_influences=False,
        export_cameras=False, export_lights=False, export_apply=False,
        export_extras=False, export_def_bones=False,
    )
    if "FINISHED" not in result or not out.is_file() or digest(raw) != expected:
        raise ValueError("The temporary clip export failed or its source copy changed.")
    typed_source = {"kind": "blend-motion"} if fbx_binding is None else {
        "kind": "fbx-motion", "fbxBinding": fbx_binding, "fbxPreflight": facts,
        **({"fbxChoice": projected_choice} if projected_choice is not None else {}),
    }
    return {"schema": 1, **typed_source, "sourceSha256": expected,
            "previewSha256": digest(out), "actionIndex": index, "actionName": name,
            "rig": label(rig.name), "frameRange": bounds, "fps": fps,
            "sourceBones": len(rig.data.bones), "visibleMeshes": sorted(label(o.name) for o in meshes),
            "driverListsDisabled": facts["driverListsDisabled"], "preserveVolumeApprox": any(
                m.use_deform_preserve_volume for o in meshes for m in o.modifiers if m.type == "ARMATURE" and m.show_viewport),
            "sourceSaved": False,
            "blenderVersion": bpy.app.version_string}
