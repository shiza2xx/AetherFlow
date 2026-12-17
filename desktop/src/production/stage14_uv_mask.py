"""One exact UV region from a read-only managed Stage 14 Blender copy."""
import bpy
import hashlib
import json
import math
from pathlib import Path
import struct
import sys
import zlib

MAX_PIXELS = 16_777_216
MAX_RASTER_VISITS = 96_000_000
MAX_FACES = 200_000
MAX_EXPLICIT_FACES = 32_768
MAX_LOOPS = 2_000_000


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def topology_digest(mesh):
    h = hashlib.sha256()
    h.update(struct.pack("<4Q", len(mesh.vertices), len(mesh.edges), len(mesh.polygons), len(mesh.loops)))
    for v in mesh.vertices:
        h.update(struct.pack("<3d", *v.co))
    for edge in mesh.edges:
        h.update(struct.pack("<2I", *edge.vertices))
    for face in mesh.polygons:
        h.update(struct.pack("<2I", face.loop_start, face.loop_total))
    for loop in mesh.loops:
        h.update(struct.pack("<I", loop.vertex_index))
    return h.hexdigest()


def paint_triangle(points, mask, width, height, work):
    px = [u * (width - 1) for u, _ in points]
    py = [v * (height - 1) for _, v in points]
    xmin, xmax = math.floor(min(px)), math.ceil(max(px))
    ymin, ymax = math.floor(min(py)), math.ceil(max(py))
    ax, bx, cx = px
    ay, by, cy = py
    denom = (by - cy) * (ax - cx) + (cx - bx) * (ay - cy)
    if abs(denom) < 1e-9:
        return work
    work += (xmax - xmin + 1) * (ymax - ymin + 1)
    if work > MAX_RASTER_VISITS:
        raise ValueError("This UV region is too large to rasterize at the chosen resolution.")
    for y in range(ymin, ymax + 1):
        start = (height - 1 - y) * width
        for x in range(xmin, xmax + 1):
            wa = ((by - cy) * (x - cx) + (cx - bx) * (y - cy)) / denom
            wb = ((cy - ay) * (x - cx) + (ax - cx) * (y - cy)) / denom
            if wa >= -1e-7 and wb >= -1e-7 and 1 - wa - wb >= -1e-7:
                mask[start + x] = 255
    return work


def png_chunk(tag, body):
    return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))


def save_mask(path, mask, width, height):
    encoded = zlib.compress(b"".join(b"\x00" + mask[y * width:(y + 1) * width] for y in range(height)), 6)
    with path.open("xb") as out:
        out.write(b"\x89PNG\r\n\x1a\n")
        out.write(png_chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)))
        out.write(png_chunk(b"IDAT", encoded))
        out.write(png_chunk(b"IEND", b""))


def exact_label(value, limit):
    return isinstance(value, str) and 0 < len(value) <= limit and value.strip() == value and value.isprintable()


def main():
    if len(sys.argv) - sys.argv.index("--") != 2 or bpy.app.version[:2] != (5, 3):
        raise ValueError("Use the bundled UV mask worker with Blender 5.3.")
    with Path(sys.argv[-1]).open("rb") as file:
        request = json.load(file)
    allowed = {"source", "inputHash", "output", "report", "object", "uvLayer", "materialName",
               "faceIndices", "width", "height"}
    if set(request) != allowed:
        raise ValueError("Invalid closed UV mask request.")
    source, output, report = (Path(request[key]) for key in ("source", "output", "report"))
    source_hash = request["inputHash"]
    if source.resolve() in {output.resolve(), report.resolve()} or output.resolve() == report.resolve():
        raise ValueError("Output must be different from the input BLEND.")
    if digest(source) != source_hash:
        raise ValueError("Input BLEND did not match the saved hash.")
    width, height, material = request["width"], request["height"], request["materialName"]
    faces = request["faceIndices"]
    if (type(width) is not int or type(height) is not int
            or not 4 <= width <= 4096 or not 4 <= height <= 4096 or width * height > MAX_PIXELS
            or not exact_label(request["object"], 160) or not exact_label(request["uvLayer"], 120)
            or (material is not None and not exact_label(material, 160))
            or not isinstance(faces, list) or len(faces) > MAX_EXPLICIT_FACES
            or any(type(i) is not int or i < 0 for i in faces) or len(set(faces)) != len(faces)
            or (not faces and material is None)):
        raise ValueError("Supply exact mesh, UV layer, bounded size and material or face list.")
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.ops.wm.open_mainfile(filepath=str(source), load_ui=False, use_scripts=False)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    obj = bpy.context.scene.objects.get(request["object"])
    if obj is None or obj.type != "MESH":
        raise ValueError("Exact mesh object is not in the saved scene.")
    mesh = obj.data
    layer = mesh.uv_layers.get(request["uvLayer"])
    if (layer is None or len(layer.data) != len(mesh.loops)
            or max(len(mesh.loops), len(mesh.vertices), len(mesh.edges), len(mesh.polygons)) > MAX_LOOPS):
        raise ValueError("Exact UV layer is missing or exceeds the supported size.")
    slots = [i for i, slot in enumerate(obj.material_slots)
             if slot.material is not None and slot.material.name == material]
    if material is not None and len(slots) != 1:
        raise ValueError("The material must match exactly one slot on this mesh.")
    slot = slots[0] if slots else None
    if faces:
        if any(i >= len(mesh.polygons) or (slot is not None and mesh.polygons[i].material_index != slot)
               for i in faces):
            raise ValueError("One or more requested faces do not belong to the exact selected region.")
        selected = set(faces)
    else:
        selected = {face.index for face in mesh.polygons if face.material_index == slot}
    if not selected or len(selected) > MAX_FACES:
        raise ValueError("The mask region is empty or too large.")
    coords = {}
    for i in selected:
        for index in mesh.polygons[i].loop_indices:
            u, v = tuple(layer.data[index].uv)
            if not (math.isfinite(u) and math.isfinite(v) and 0 <= u <= 1 and 0 <= v <= 1):
                raise ValueError("Selected UV coordinates leave the 0–1 tile.")
            coords[index] = (u, v)
    mesh.calc_loop_triangles()
    mask = bytearray(width * height)
    work = 0
    for tri in mesh.loop_triangles:
        if tri.polygon_index in selected:
            work = paint_triangle([coords[loop] for loop in tri.loops], mask, width, height, work)
    count = mask.count(255)
    if not count:
        raise ValueError("The selected UV region did not cover any pixels.")
    if digest(source) != source_hash:
        raise ValueError("Input BLEND changed during mask creation.")
    save_mask(output, mask, width, height)
    summary = {"format": 1, "profile": "native-character-uv-region-mask", "inputHash": source_hash,
               "outputHash": digest(output), "object": obj.name, "uvLayer": layer.name,
               "materialName": material, "slotIndex": slot, "faceIndices": sorted(selected),
               "maskedPixels": count, "width": width, "height": height,
               "topologyFingerprint": topology_digest(mesh), "autoexec": "disabled-by-runner"}
    with report.open("x", encoding="utf-8") as file:
        json.dump(summary, file, sort_keys=True, indent=2)


if __name__ == "__main__":
    main()
