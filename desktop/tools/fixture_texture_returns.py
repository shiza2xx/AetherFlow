"""Generate offline fixture GLBs from app-exported FBXs; not a Tripo client."""
import json
from pathlib import Path
import sys
import bpy

cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
out = Path(cfg["output"])
out.mkdir(parents=True, exist_ok=True)
for i, row in enumerate(cfg["groups"]):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.ops.import_scene.fbx(filepath=row["path"], use_anim=False)
    meshes = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    if not meshes:
        raise ValueError(f"No fixture mesh for {row['key']}.")
    mat = bpy.data.materials.new(f"OfflineTexture_{row['key']}")
    mat.diffuse_color = (.18 + .09 * (i % 5), .7 - .08 * (i % 7), .48, 1)
    mat.use_nodes = True
    image = bpy.data.images.new(f"Fixture_{row['key']}", width=16, height=16, alpha=False)
    image.pixels[:] = [v for y in range(16) for x in range(16)
                       for v in ((*mat.diffuse_color[:3], 1.) if (x // 4 + y // 4) % 2 == 0 else (.07, .14, .28, 1.))]
    image.pack()
    node = mat.node_tree.nodes.new("ShaderNodeTexImage")
    node.image = image
    shader = mat.node_tree.nodes.get("Principled BSDF")
    mat.node_tree.links.new(node.outputs["Color"], shader.inputs["Base Color"])
    if row["key"] == "head":
        normal_image = bpy.data.images.new("Fixture_Head_Normal", width=16, height=16, alpha=False)
        normal_image.colorspace_settings.name = "Non-Color"
        normal_image.pixels[:] = [.5, .5, 1., 1.] * 256
        normal_image.pack()
        normal_texture = mat.node_tree.nodes.new("ShaderNodeTexImage")
        normal_texture.image = normal_image
        normal = mat.node_tree.nodes.new("ShaderNodeNormalMap")
        mat.node_tree.links.new(normal_texture.outputs["Color"], normal.inputs["Color"])
        mat.node_tree.links.new(normal.outputs["Normal"], shader.inputs["Normal"])

    for o in meshes:
        o.data.materials.clear()
        o.data.materials.append(mat)
        for f in o.data.polygons:
            f.material_index = 0
        if not o.data.uv_layers.active:
            uv = o.data.uv_layers.new(name="FixtureUV")
            for f in o.data.polygons:
                for corner, idx in enumerate(f.loop_indices):
                    uv.data[idx].uv = ((0., 0.), (1., 0.), (0., 1.))[corner % 3]
        o.data.update()
    args = {"export_format":"GLB", "export_animations":False, "export_skins":False}
    path = out / (row["key"] + ".glb")
    bpy.ops.export_scene.gltf(filepath=str(path), **args)
    if row["key"] == "head":
        mesh = meshes[0].data
        mesh.vertices[0].co += (type(mesh.vertices[0].co))((.2,.3,.4))
        mesh.update()
        bpy.ops.export_scene.gltf(filepath=str(out / "bad-head.glb"), **args)
