"""Export a deterministic weighted, single-clip GLB fixture with Blender 5.3."""
from pathlib import Path
import math
import sys

import bpy


def export(path):
    result = bpy.ops.export_scene.gltf(
        filepath=str(path), export_format="GLB",
        export_animation_mode="ACTIVE_ACTIONS", export_force_sampling=True,
        export_animations=True, export_skins=True, export_morph=False,
        export_frame_range=False, export_all_influences=False,
    )
    if "FINISHED" not in result:
        raise RuntimeError("GLB export failed")


def controlled():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.object.armature_add()
    rig = bpy.context.object
    rig.name = "MotionProof"
    b = rig.pose.bones[0]
    bpy.ops.mesh.primitive_cube_add(size=1.5)
    obj = bpy.context.object
    obj.name = "Weighted proof"
    group = obj.vertex_groups.new(name=b.name)
    group.add(list(range(len(obj.data.vertices))), 1., "REPLACE")
    mod = obj.modifiers.new("Rig", "ARMATURE")
    mod.object = rig
    mat = bpy.data.materials.new("Checkered teal")
    mat.diffuse_color = (.16,.65,.38,1.)
    obj.data.materials.append(mat)
    scene = bpy.context.scene
    scene.render.fps = 24
    scene.frame_start = 0
    scene.frame_end = 72
    b.rotation_mode = "XYZ"
    for frame, x, angle in [(0,0.,0.),(24,.8,math.pi/3),(48,-.8,-math.pi/3),(72,0.,0.)]:
        b.location.x=x
        b.rotation_euler.y=angle
        b.keyframe_insert(data_path="location",frame=frame)
        b.keyframe_insert(data_path="rotation_euler",frame=frame)
    rig.animation_data.action.name="Weighted rig proof"
    scene.frame_set(0)


if __name__ == "__main__":
    args = sys.argv[sys.argv.index("--")+1:]
    controlled()
    export(Path(args[0]).resolve())
