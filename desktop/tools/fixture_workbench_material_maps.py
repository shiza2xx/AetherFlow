"""Generate Blender 5.3 map-binding and UV edge cases."""
import struct
import sys
import zlib
from pathlib import Path

import bpy

root = Path(sys.argv[-1]).resolve()
root.mkdir(parents=True, exist_ok=True)
bpy.ops.wm.read_factory_settings(use_empty=True)


def png(path, rgb):
    def chunk(name, body):
        return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))
    header = struct.pack(">IIBBBBB", 24, 16, 8, 2, 0, 0, 0)
    body = (b"\x00" + bytes(rgb) * 24) * 16
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                     + chunk(b"IDAT", zlib.compress(body)) + chunk(b"IEND", b""))


def packed(name, rgb, non_color=False):
    path = root / (name + ".png")
    png(path, rgb)
    image = bpy.data.images.load(str(path))
    image.name = name
    if non_color:
        image.colorspace_settings.name = "Non-Color"
    image.pack()
    return image


def material(name):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    return m, m.node_tree, m.node_tree.nodes["Principled BSDF"]


def cube(name, position, render, mat):
    bpy.ops.mesh.primitive_cube_add(size=1, location=position)
    o = bpy.context.active_object
    o.name = name
    mesh = o.data
    original = mesh.uv_layers.active
    original.name = "UV_Edit"
    mesh.uv_layers.new(name="UV_Render", do_init=True)
    mesh.uv_layers.new(name="UV_Other", do_init=True)
    mesh.uv_layers.active = original
    mesh.uv_layers[render].active_render = True
    assert mesh.uv_layers.active.name == "UV_Edit"
    assert mesh.uv_layers[render].active_render
    mesh.materials.append(mat)
    return o


base_image = packed("QA Base Packed", (115, 77, 165))
normal_image = packed("QA Normal Packed", (130, 120, 255), True)
m, tree, shader = material("A Shared UV Evidence")
base = tree.nodes.new("ShaderNodeTexImage")
base.name = "QA Implicit Vector"
base.image = base_image
tree.links.new(base.outputs["Color"], shader.inputs["Base Color"])
img = tree.nodes.new("ShaderNodeTexImage")
img.name = "QA Explicit Normal Sample"
img.image = normal_image
uv = tree.nodes.new("ShaderNodeUVMap")
uv.uv_map = "UV_Edit"
tree.links.new(uv.outputs["UV"], img.inputs["Vector"])
normal = tree.nodes.new("ShaderNodeNormalMap")
normal.space = "TANGENT"
normal.uv_map = "UV_Render"
tree.links.new(img.outputs["Color"], normal.inputs["Color"])
tree.links.new(normal.outputs["Normal"], shader.inputs["Normal"])
a = cube("QA Visible North", (-1, 0, 0), "UV_Render", m)
b = cube("QA Visible South", (1, 0, 0), "UV_Other", m)

m2, tree2, shader2 = material("B Coordinate UV")
image2 = tree2.nodes.new("ShaderNodeTexImage")
image2.image = base_image
coordinate = tree2.nodes.new("ShaderNodeTexCoord")
tree2.links.new(coordinate.outputs["UV"], image2.inputs["Vector"])
tree2.links.new(image2.outputs["Color"], shader2.inputs["Base Color"])
cube("QA Coordinate Object", (0, 2, 0), "UV_Other", m2)

m3, tree3, shader3 = material("C Unsupported Mapping")
image3 = tree3.nodes.new("ShaderNodeTexImage")
image3.image = base_image
mapping = tree3.nodes.new("ShaderNodeMapping")
tree3.links.new(mapping.outputs["Vector"], image3.inputs["Vector"])
tree3.links.new(image3.outputs["Color"], shader3.inputs["Base Color"])
cube("QA Complex Object", (0, -2, 0), "UV_Render", m3)
unused, _, _ = material("D Unused Slot")
a.data.materials.append(unused) # no polygon uses index 1

bpy.ops.wm.save_as_mainfile(filepath=str(root / "UV-Evidence.blend"), compress=True, check_existing=False)
# Asymmetric wide maps reveal a flipped V or a letterbox offset even when
# a centered mark would look correct. The 1200px thumbnail rounds the height.
def landmarks(name, top, bottom, non_color=False, bars=False):
    width, height = 2048, 1025
    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))
    rows = bytearray()
    for y in range(height):
        marker = top if 94 <= y < 214 else bottom if 810 <= y < 930 else (40, 48, 62)
        row = bytes((40, 48, 62)) * 300 + bytes(marker) * 220 + bytes((40, 48, 62)) * (width - 520)
        if bars and y < 128:
            even, odd = ((248, 23, 45), (9, 113, 231)) if y < 57 else ((19, 170, 61), (220, 100, 17))
            row = (bytes(even) + bytes(odd)) * 64 + row[128 * 3:]
        rows.extend(b"\0" + row)
    path = root / (name + ".png")
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
                     + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
    image = bpy.data.images.load(str(path))
    image.name = name
    if non_color:
        image.colorspace_settings.name = "Non-Color"
    image.pack()
    return image

base.image = landmarks("QA Wide Base", (210, 41, 58), (224, 142, 35))
img.image = landmarks("QA Wide Normal", (91, 126, 229), (79, 156, 214), True)
bpy.ops.wm.save_as_mainfile(filepath=str(root / "UV-Landmarks.blend"), compress=True, check_existing=False)
base.image = landmarks("QA Fine Base", (210, 41, 58), (224, 142, 35), bars=True)
bpy.ops.wm.save_as_mainfile(filepath=str(root / "UV-Crop.blend"), compress=True, check_existing=False)
base.image = base_image
img.image = normal_image
# This negative fixture refers only to an intentionally absent file.
bad = bpy.data.images.new("QA Unpacked External", 4, 4)
bad.source = "FILE"
bad.filepath = "//not-present-external.png"
base.image = bad
bpy.ops.wm.save_as_mainfile(filepath=str(root / "UV-External.blend"), compress=True, check_existing=False)
