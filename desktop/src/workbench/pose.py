"""Conservative single-rig, single-slot, integer-frame preview for a checked BLEND."""
import math
import re

import bpy
from mathutils import Matrix

LIMIT = 1_048_574
TRANSFORMS = {"location", "rotation_quaternion", "rotation_euler", "rotation_axis_angle", "scale"}
BONE_PATH = re.compile(r'^pose\.bones\["(?:[^"\\]|\\.)+"\]\.([a-z_]+)$')


def isolated_rig(rigs, scene):
    if len(rigs) != 1:
        return None
    rig = rigs[0]
    if not rig.visible_get(view_layer=bpy.context.view_layer):
        return None
    # Do not silently blend NLA, other active objects, or animated shape keys.
    animated = {}
    groups = ("objects", "shape_keys", "meshes", "curves", "armatures", "materials",
              "node_groups", "scenes", "worlds", "cameras", "lights")
    for group in groups:
        for obj in getattr(bpy.data, group):
            animated[obj.as_pointer()] = obj
    for obj in scene.objects:
        for mat in obj.material_slots:
            if mat.material and mat.material.node_tree:
                animated[mat.material.node_tree.as_pointer()] = mat.material.node_tree
    if scene.world and scene.world.node_tree:
        animated[scene.world.node_tree.as_pointer()] = scene.world.node_tree
    for obj in animated.values():
        d = getattr(obj, "animation_data", None)
        if d and (len(d.nla_tracks) or d.use_tweak_mode or (obj != rig and d.action is not None)):
            return None
    d = rig.animation_data
    if d and (d.action_blend_type != "REPLACE" or d.action_influence != 1.0):
        return None
    return rig


def binding(rig, action, *, exact_active_only=False):
    if rig is None or len(action.slots) != 1 or len(action.layers) != 1:
        return None
    slot = action.slots[0]
    if slot.target_id_type != "OBJECT":
        return None
    d = rig.animation_data
    exact_active = d and d.action == action and d.action_slot == slot
    if exact_active_only and not exact_active:
        return None
    # Inactive clips only accept the exact saved slot identity of this rig, never
    # just "first armature", structural similarity, or a guessed name prefix.
    if not exact_active and not (
        d and d.action_slot and d.action_slot.identifier == slot.identifier
        and slot.identifier == "OB" + rig.name
        and not slot.users()
    ):
        return None
    layer = action.layers[0]
    if len(layer.strips) != 1 or layer.strips[0].type != "KEYFRAME":
        return None
    bags = layer.strips[0].channelbags
    if len(bags) != 1 or bags[0].slot_handle != slot.handle:
        return None
    seen_bone = False
    if not 1 <= len(bags[0].fcurves) <= 8192:
        return None
    for c in bags[0].fcurves:
        if c.mute:
            continue
        bone = BONE_PATH.fullmatch(c.data_path)
        prop = bone[1] if bone else c.data_path
        if prop not in TRANSFORMS:
            return None
        try:
            if not 0 <= c.array_index < len(rig.path_resolve(c.data_path)):
                return None
        except (ValueError, TypeError):
            return None
        seen_bone |= bool(bone)
    if not seen_bone:
        return None
    a, b = map(float, action.frame_range)
    if not math.isfinite(a) or not math.isfinite(b) or a < -LIMIT or b > LIMIT or math.ceil(a) > math.floor(b):
        return None
    return slot


def sample(scene, layer, rig, action, slot, frame):
    first, last = map(float, action.frame_range)
    if type(frame) is not int or not math.ceil(first) <= frame <= math.floor(last):
        raise ValueError("Frame is outside this clip's integer range.")
    d = rig.animation_data_create()
    # Clear inherited posed transforms from the active action before applying a
    # different channel set; the snapshot is still evaluated by Blender.
    for bone in rig.pose.bones:
        bone.matrix_basis = Matrix.Identity(4)
    d.action = action
    d.action_slot = slot
    if d.action != action or d.action_slot != slot:
        raise ValueError("Blender refused this exact rig/action slot.")
    rig.data.pose_position = "POSE"
    scene.frame_set(frame)
    layer.update()
    if scene.frame_current != frame:
        raise ValueError("Blender did not evaluate the requested frame.")
