"""Generate small single-rig, incompatible-slot, and mixed-NLA Workbench fixtures."""
from pathlib import Path
import sys

import bpy


def make(directory):
    directory.mkdir(parents=True, exist_ok=True)
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.object.armature_add()
    rig = bpy.context.object
    rig.name = "FrameProof"
    bone = rig.pose.bones[0]
    bpy.ops.mesh.primitive_cube_add(size=2)
    mesh = bpy.context.object
    mesh.name = "Skinned cube"
    group = mesh.vertex_groups.new(name=bone.name)
    group.add(list(range(len(mesh.data.vertices))), 1.0, "REPLACE")
    md = mesh.modifiers.new("One bone", "ARMATURE")
    md.object = rig

    def animate(name, offset):
        data = rig.animation_data_create()
        data.action = None
        for frame, x in [(1, 0), (11, offset)]:
            bone.location.x = x
            bone.keyframe_insert(data_path="location", frame=frame)
        a = data.action
        a.name = name
        a.use_fake_user = True
        return a

    dormant = animate("A exact saved slot", 2)
    unsupported = animate("B incompatible dormant slot", 4)
    unsupported.slots[0].name_display = "Other rig"
    active = animate("C active", 6)
    dormant.slots[0].name_display = rig.name
    active.slots[0].name_display = rig.name
    bpy.context.scene.frame_set(1)
    bpy.ops.wm.save_as_mainfile(filepath=str(directory / "frames.blend"))
    data = rig.animation_data
    data.nla_tracks.new().name = "Not supported in isolated sample"
    bpy.ops.wm.save_as_mainfile(filepath=str(directory / "mixed-nla.blend"))


if __name__ == "__main__":
    make(Path(sys.argv[-1]).resolve())
