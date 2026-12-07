"""One exact checked BLEND action, baked once to a temporary single-clip GLB."""
import math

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


def write_clip(root, raw, expected, scene, layer, rig, meshes, actions, slots, request, facts, label, digest):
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
    name = label(action.name)[:96]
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
    return {"schema": 1, "kind": "blend-motion", "sourceSha256": expected,
            "previewSha256": digest(out), "actionIndex": index, "actionName": name,
            "rig": label(rig.name), "frameRange": bounds, "fps": fps,
            "sourceBones": len(rig.data.bones), "visibleMeshes": sorted(label(o.name) for o in meshes),
            "driverListsDisabled": facts["driverListsDisabled"], "preserveVolumeApprox": any(
                m.use_deform_preserve_volume for o in meshes for m in o.modifiers if m.type == "ARMATURE" and m.show_viewport),
            "sourceSaved": False,
            "blenderVersion": bpy.app.version_string}
