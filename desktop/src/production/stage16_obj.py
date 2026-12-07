"""Static Wavefront export from the exact approved GLB, never from a live scene."""
import hashlib
import json
import math
import re
import sys
from pathlib import Path

import bpy
from mathutils import Vector


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def reset():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False


def source(path):
    reset()
    if "FINISHED" not in bpy.ops.import_scene.gltf(filepath=str(path)):
        raise ValueError("Blender could not reopen the approved GLB.")
    shapes = {bone.custom_shape for obj in bpy.context.scene.objects if obj.type == "ARMATURE"
              for bone in obj.pose.bones if bone.custom_shape}
    for obj in bpy.context.scene.objects:
        if obj.type == "ARMATURE":
            obj.data.pose_position = "REST"
    bpy.context.view_layer.update()
    return [obj for obj in bpy.context.scene.objects if obj.type == "MESH" and obj not in shapes]


def inspect(meshes, evaluated=False):
    minimum, maximum = [math.inf] * 3, [-math.inf] * 3
    triangles = corners = uv_corners = 0
    graphs = set()
    tree = bpy.context.evaluated_depsgraph_get() if evaluated else None
    for obj in meshes:
        obj = obj.evaluated_get(tree) if evaluated else obj
        m = obj.data
        m.calc_loop_triangles()
        triangles += len(m.loop_triangles)
        corners += len(m.loops)
        if m.uv_layers.active:
            uv_corners += len(m.loops)
        for cube in obj.bound_box:
            xyz = obj.matrix_world @ Vector(cube)
            for i, v in enumerate(xyz):
                if not math.isfinite(v):
                    raise ValueError("OBJ geometry has non-finite bounds.")
                minimum[i] = min(minimum[i], v)
                maximum[i] = max(maximum[i], v)
        for p in m.polygons:
            material = m.materials[p.material_index] if p.material_index < len(m.materials) else None
            if material:
                graphs.add(material.name)
    if not triangles:
        raise ValueError("OBJ export contains no mesh surface.")
    return {"triangles": triangles, "corners": corners, "uvCorners": uv_corners,
            "bounds": [minimum, maximum], "materials": len(graphs)}


def stage_images(root):
    for image in bpy.data.images:
        if image.source != "FILE":
            continue
        if not image.packed_file:
            raise ValueError("Approved GLB texture has no embedded bytes: " + image.name)
        data = bytes(image.packed_file.data)
        if data.startswith(b"\x89PNG\r\n\x1a\n"):
            ext = "png"
        elif data.startswith(b"\xff\xd8"):
            ext = "jpg"
        else:
            raise ValueError("OBJ package requires embedded PNG or JPEG textures: " + image.name)
        name = f"tex-{hashlib.sha256(data).hexdigest()}.{ext}"
        file = root / name
        if not file.exists():
            file.write_bytes(data)
        image.filepath = str(file)
        image.filepath_raw = str(file)


def referenced_maps(root):
    seen = set()
    for line in (root / "character.mtl").read_text(encoding="utf-8").splitlines():
        bits = line.split()
        if not bits or bits[0].startswith("#"):
            continue
        if bits[0].startswith("map_") or bits[0] in ("bump", "norm", "disp", "decal", "refl"):
            name = bits[-1]
            if not re.fullmatch(r"tex-[0-9a-f]{64}\.(png|jpg)", name):
                raise ValueError("OBJ material did not retain a portable texture path: " + line)
            path = root / name
            if not path.is_file() or path.is_symlink() or sha(path) != name[4:68]:
                raise ValueError("OBJ material texture failed its byte check: " + name)
            seen.add(name)
    return seen


def check_obj(path):
    library = []
    normal_faces = uv_faces = 0
    with path.open(encoding="utf-8") as file:
        for line in file:
            if line.startswith("mtllib "):
                library.append(line.strip())
            if line.startswith("f "):
                corners = [token.split("/") for token in line.split()[1:]]
                n = len(corners)
                normal_faces += sum(len(c) == 3 and bool(c[2]) for c in corners)
                uv_faces += sum(len(c) >= 2 and bool(c[1]) for c in corners)
    if library != ["mtllib character.mtl"]:
        raise ValueError("OBJ did not reference its local material library.")
    return normal_faces, uv_faces


def main():
    request = json.loads(Path(sys.argv[sys.argv.index("--") + 1]).read_text(encoding="utf-8"))
    src, root = Path(request["input"]), Path(request["bundle"])
    obj = root / "character.obj"
    if sha(src) != request["inputHash"]:
        raise ValueError("Approved GLB bytes changed before OBJ export.")
    meshes = source(src)
    if request["mode"] == "generate-final-obj":
        bpy.ops.object.select_all(action="DESELECT")
        for mesh in meshes:
            mesh.select_set(True)
        stage_images(root)
        result = bpy.ops.wm.obj_export(filepath=str(obj), export_materials=True, export_uv=True,
                                       export_normals=True, export_selected_objects=True,
                                       export_triangulated_mesh=True, path_mode="RELATIVE")
        if "FINISHED" not in result:
            raise ValueError("Blender did not write the OBJ.")
        refs = referenced_maps(root)
        for item in root.glob("tex-*"):
            if item.name not in refs:
                item.unlink()
        result = {"outputHash": sha(obj)}
    elif request["mode"] == "verify-final-obj":
        if sha(obj) != request["outputHash"]:
            raise ValueError("Staged OBJ changed before Blender reimport.")
        expected = inspect(meshes, evaluated=True)
        normals, uvs = check_obj(obj)
        refs = referenced_maps(root)
        reset()
        if "FINISHED" not in bpy.ops.wm.obj_import(filepath=str(obj)):
            raise ValueError("Blender could not reopen the exact OBJ.")
        actual = inspect([o for o in bpy.context.scene.objects if o.type == "MESH"])
        loaded = set()
        for im in bpy.data.images:
            if im.source == "FILE":
                path = Path(bpy.path.abspath(im.filepath)).resolve()
                if path.parent != root or path.name not in refs or int(im.size[0]) <= 0:
                    raise ValueError("Blender did not decode an OBJ texture from the delivered folder.")
                loaded.add(path.name)
        if (expected["triangles"] != actual["triangles"]
                or expected["materials"] != actual["materials"]
                or expected["uvCorners"] != uvs
                or actual["uvCorners"] < uvs or normals != 3 * actual["triangles"]
                or loaded != refs
                or any(abs(a - b) > max(1e-5, abs(a) * 1e-5)
                       for aa, bb in zip(expected["bounds"], actual["bounds"])
                       for a, b in zip(aa, bb))):
            raise ValueError("OBJ reimport changed geometry, UV presence or material dependencies: "
                             + repr((expected, actual, normals, uvs, loaded, refs)))
        files = {f: sha(root / f) for f in ["character.obj", "character.mtl", *sorted(refs)]}
        result = {"profile": "static-ancillary", "blenderReimported": True,
                  "inputHash": request["inputHash"], "files": files, "triangles": actual["triangles"],
                  "materials": actual["materials"], "uvCorners": uvs, "normalCorners": normals}
    else:
        raise ValueError("Unknown OBJ operation.")
    result.update(format=1, mode=request["mode"], sourceHash=request["inputHash"],
                  autoexec="disabled", blenderVersion=bpy.app.version_string)
    Path(request["report"]).write_text(json.dumps(result), encoding="utf-8")


if __name__ == "__main__":
    main()
