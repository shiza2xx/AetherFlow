"""Generate positive and negative local Workbench fixtures with Blender 5.3."""
import sys
from pathlib import Path

import bpy

root = Path(sys.argv[-1]).resolve()
root.mkdir(parents=True, exist_ok=True)
bpy.context.preferences.filepaths.use_scripts_auto_execute = False


def cube(name):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.ops.mesh.primitive_cube_add()
    obj = bpy.context.active_object
    obj.name = name
    return obj


def save(name):
    bpy.ops.wm.save_as_mainfile(filepath=str(root / name), compress=True, check_existing=False)


good = cube("Workbench reference cube")
good.driver_add("location", 2).driver.expression = "0.5"
save("packed.blend")

bad = cube("Workbench external image probe")
mat = bpy.data.materials.new("Unpacked test material")
mat.use_nodes = True
img = bpy.data.images.new("Unpacked image probe", 2, 2)
img.source = "FILE"
img.filepath = "//intentional-missing.png"
node = mat.node_tree.nodes.new("ShaderNodeTexImage")
node.image = img
mat.node_tree.links.new(node.outputs["Color"], mat.node_tree.nodes["Principled BSDF"].inputs["Base Color"])
bad.data.materials.append(mat)
save("external.blend")

cube("Workbench library cube")
save("qa-library.blend")
bpy.ops.wm.read_factory_settings(use_empty=True)
with bpy.data.libraries.load(str(root / "qa-library.blend"), link=True) as (original, linked):
    linked.objects = original.objects
for o in linked.objects:
    if o:
        bpy.context.scene.collection.objects.link(o)
save("linked.blend")
