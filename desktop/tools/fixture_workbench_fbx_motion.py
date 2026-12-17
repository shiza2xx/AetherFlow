"""Author synthetic binary FBX Workbench motion/closed-format fixtures (Blender 5.3)."""
from pathlib import Path
import sys

import bpy

# Use the same small, local PNG writer as the existing static FBX fixture.
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.dont_write_bytecode = True
from fixture_workbench_fbx import flat_png


def author(folder):
    folder.mkdir(parents=True, exist_ok=True)
    bpy.ops.wm.read_factory_settings(use_empty=True)
    rig = bpy.data.objects.new("FBX motion rig", bpy.data.armatures.new("Two connected bones"))
    bpy.context.collection.objects.link(rig)
    bpy.context.view_layer.objects.active = rig
    rig.select_set(True)
    bpy.ops.object.mode_set(mode="EDIT")
    root = rig.data.edit_bones.new("Root")
    root.head, root.tail = (0, 0, 0), (0, 0, 1)
    tip = rig.data.edit_bones.new("Tip")
    tip.head, tip.tail, tip.parent, tip.use_connect = (0, 0, 1), (0, 0, 2), root, True
    bpy.ops.object.mode_set(mode="OBJECT")

    mesh = bpy.data.meshes.new("Asymmetric strip mesh")
    xyz = [(-.38, 0, .1), (.5, 0, .12), (-.52, 0, 1), (.33, 0, 1.06), (-.21, 0, 1.77), (.58, 0, 1.52)]
    mesh.from_pydata(xyz, [], [(0, 1, 3), (0, 3, 2), (2, 3, 5), (2, 5, 4)])
    strip = bpy.data.objects.new("Asymmetric strip", mesh)
    bpy.context.collection.objects.link(strip)
    uv = mesh.uv_layers.new(name="UVMap")
    for loop in mesh.loops:
        x, _, z = xyz[loop.vertex_index]
        uv.data[loop.index].uv = (x / 1.6 + .44, z / 2.4 + .08)
    lower = strip.vertex_groups.new(name="Root")
    upper = strip.vertex_groups.new(name="Tip")
    lower.add([0, 1], 1., "REPLACE")
    lower.add([2, 3], .45, "REPLACE")
    upper.add([2, 3], .55, "REPLACE")
    upper.add([4, 5], 1., "REPLACE")
    strip.parent = rig
    strip.modifiers.new("Skin", "ARMATURE").object = rig

    png = folder / "outside-fbx-texture.png"
    flat_png(png, (219, 35, 44, 255))
    mat = bpy.data.materials.new("Packed cherry")
    mat.use_nodes = True
    nodes = mat.node_tree.nodes
    tex = nodes.new("ShaderNodeTexImage")
    tex.image = bpy.data.images.load(str(png))
    mat.node_tree.links.new(tex.outputs["Color"], nodes.get("Principled BSDF").inputs["Base Color"])
    mesh.materials.append(mat)

    scene = bpy.context.scene
    scene.frame_start, scene.frame_end, scene.render.fps = 1, 49, 24
    b = rig.pose.bones["Tip"]
    b.rotation_mode = "XYZ"

    def sweep(name, shift):
        for frame, angle in [(1, 0.), (25, .9), (49, -.4)]:
            b.rotation_euler.z = angle + shift
            b.keyframe_insert(data_path="rotation_euler", frame=frame)
            # An explicit bound object channel on the same rig is permitted.
            rig.keyframe_insert(data_path="location", frame=frame)
        rig.animation_data.action.name = name
        scene.frame_set(1)
        return rig.animation_data.action

    first = sweep("Weighted forward sweep", 0.)

    def export(name, *, embedded=True, all_actions=False):
        answer = bpy.ops.export_scene.fbx(
            filepath=str(folder / name), object_types={"ARMATURE", "MESH"},
            use_mesh_modifiers=False, add_leaf_bones=False, bake_anim=True,
            bake_anim_use_nla_strips=False, bake_anim_use_all_actions=all_actions,
            path_mode="COPY" if embedded else "ABSOLUTE", embed_textures=embedded,
        )
        if "FINISHED" not in answer:
            raise RuntimeError("FBX fixture export failed")

    export("one-clip.fbx")
    export("external.fbx", embedded=False)
    scene.render.fps_base = 1.001
    export("fractional-fps.fbx")
    scene.render.fps_base = 1.
    first.use_fake_user = True
    rig.animation_data.action = None
    sweep("Different second sweep", -.2)
    export("two-stacks.fbx", all_actions=True)
    scene.render.fps_base = 1.001
    export("two-stacks-fractional.fbx", all_actions=True)
    # An available but different file must never replace the packed image or
    # turn the separate external-texture fixture into a permitted input.
    flat_png(png, (12, 208, 38, 255))


if __name__ == "__main__":
    author(Path(sys.argv[-1]).resolve())
