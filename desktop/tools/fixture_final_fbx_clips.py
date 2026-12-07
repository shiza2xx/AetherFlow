"""Add two controlled skeletal clips to a disposable weight-master copy for QA."""
import sys
from pathlib import Path
import bpy
from mathutils import Matrix

source, output = map(Path, sys.argv[-2:])
if output.exists() or source.resolve() == output.resolve():
    raise ValueError("Choose a new disposable animation fixture path.")
bpy.context.preferences.filepaths.use_scripts_auto_execute = False
bpy.ops.wm.open_mainfile(filepath=str(source), load_ui=False, use_scripts=False)
rig, = [o for o in bpy.context.scene.objects if o.type == "ARMATURE"]
rig.data.pose_position = "POSE"
bone = rig.pose.bones[0]
bone.rotation_mode = "XYZ"
data = rig.animation_data_create()
scene = bpy.context.scene
scene.frame_start = 1
scene.frame_end = 47
first = None
for name, axis, keys in [
    ("QA_Turn", 2, [(3, 0), (9, .31), (15, -.17), (21, 0)]),
    ("QA_Nod", 0, [(31, 0), (38, -.22), (42, .16), (47, 0)]),
]:
    data.action = None
    bone.matrix_basis = Matrix.Identity(4)
    for frame, angle in keys:
        bone.rotation_euler = tuple(angle if i == axis else 0. for i in range(3))
        bone.keyframe_insert(data_path="rotation_euler", frame=frame, group=bone.name)
    data.action.name = name
    data.action.use_fake_user = True
    if first is None:
        first = (data.action, data.action_slot)
data.action, data.action_slot = first
scene.frame_set(3)
bpy.ops.wm.save_as_mainfile(filepath=str(output))
