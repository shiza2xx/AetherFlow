"""Generate self-contained and external-texture FBX controls with Blender 5.3."""
from pathlib import Path
import struct
import sys
import zlib

import bpy


def flat_png(path, rgba):
    def chunk(name, payload):
        return struct.pack(">I", len(payload)) + name + payload + struct.pack(">I", zlib.crc32(name + payload))
    width = height = 16
    pixels = (b"\x00" + bytes(rgba) * width) * height
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


def make(directory):
    directory.mkdir(parents=True, exist_ok=True)
    red = directory / "outside-control.png"
    flat_png(red, (219, 35, 44, 255))
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.mesh.primitive_cube_add()
    obj = bpy.context.object
    obj.name = "Embedded texture control"
    material = bpy.data.materials.new("Embedded cherry")
    material.use_nodes = True
    nodes = material.node_tree.nodes
    texture = nodes.new("ShaderNodeTexImage")
    texture.image = bpy.data.images.load(str(red))
    material.node_tree.links.new(texture.outputs["Color"], nodes.get("Principled BSDF").inputs["Base Color"])
    obj.data.materials.append(material)
    obj.keyframe_insert(data_path="location", frame=1)
    obj.location.z = 0.3
    obj.keyframe_insert(data_path="location", frame=13)
    # External reference left present, changed to a very different image after the embedded export.
    bpy.ops.export_scene.fbx(filepath=str(directory / "external.fbx"), path_mode="ABSOLUTE",
                             embed_textures=False, bake_anim=False)
    bpy.ops.export_scene.fbx(filepath=str(directory / "embedded.fbx"), path_mode="COPY",
                             embed_textures=True, bake_anim=True,
                             bake_anim_use_nla_strips=False, bake_anim_use_all_actions=False)
    flat_png(red, (12, 208, 38, 255))
    (directory / "ascii.fbx").write_text("; FBX 7.4.0 project file\n", encoding="ascii")


if __name__ == "__main__":
    make(Path(sys.argv[-1]).resolve())
