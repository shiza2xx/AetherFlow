"""Convert only the private, parsed Wavefront snapshot into an embedded GLB."""
import hashlib
import json
import sys
from pathlib import Path

import bpy
from bpy_extras.node_shader_utils import PrincipledBSDFWrapper

sys.path.insert(0, str(Path(__file__).resolve().parent))
from mesh_fbx import inventory, compare, sha


def bindings(root=None):
    """Report exact texture bytes for materials assigned to actual faces."""
    maps = {}
    for obj in bpy.context.scene.objects:
        if obj.type != "MESH":
            continue
        mesh = obj.data
        for index in {p.material_index for p in mesh.polygons}:
            mat = mesh.materials[index] if index < len(mesh.materials) else None
            if mat is None:
                continue
            tex = PrincipledBSDFWrapper(mat, is_readonly=True).base_color_texture
            image = tex.image if tex else None
            if image is None:
                continue
            if not mesh.uv_layers.active:
                raise ValueError("Textured OBJ mesh has no UV coordinates.")
            if root is not None:
                path = Path(bpy.path.abspath(image.filepath)).resolve(strict=True)
                if path.parent != root or not path.name.startswith("map-"):
                    raise ValueError("Material did not use a checked local image.")
            if not all(image.size):
                raise ValueError("A required OBJ texture could not be decoded.")
            if not image.packed_file and root is not None:
                image.pack()
            if not image.packed_file:
                raise ValueError("GLB did not retain an embedded OBJ texture.")
            maps[mat.name] = hashlib.sha256(bytes(image.packed_file.data)).hexdigest()
    return maps


def reset():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False


def main(cfg):
    src, dst = Path(cfg["input"]), Path(cfg["output"])
    if sha(src) != cfg["inputHash"]:
        raise ValueError("Selected OBJ snapshot changed before import.")
    reset()
    if "FINISHED" not in bpy.ops.wm.obj_import(filepath=str(src), use_split_objects=True,
                                                use_split_groups=True, validate_meshes=True):
        raise ValueError("Blender did not reopen the selected OBJ snapshot.")
    before = inventory(label="OBJ")
    if sum(x["triangles"] for x in before.values()) != cfg["triangles"]:
        raise ValueError("Imported mesh does not match the OBJ polygon count.")
    if bindings(src.parent) != cfg["baseMaps"]:
        raise ValueError("One or more assigned OBJ materials did not reopen with their original base map.")
    if "FINISHED" not in bpy.ops.export_scene.gltf(
            filepath=str(dst), export_format="GLB", export_animations=False,
            export_skins=False, export_morph=False, export_cameras=False, export_lights=False):
        raise ValueError("Blender could not write the production GLB.")
    reset()
    if "FINISHED" not in bpy.ops.import_scene.gltf(filepath=str(dst)):
        raise ValueError("Blender could not reopen the production GLB.")
    after = inventory(label="OBJ")
    compare(before, after, label="OBJ")
    maps = bindings()
    if maps != cfg["baseMaps"]:
        raise ValueError("Derived GLB did not retain the exact assigned OBJ base maps.")
    if sha(src) != cfg["inputHash"]:
        raise ValueError("Selected OBJ snapshot changed during import.")
    return dict(format=1, mode=cfg["mode"], sourceHash=cfg["inputHash"],
                autoexec="disabled", blenderVersion=bpy.app.version_string,
                reopened=True, outputHash=sha(dst), triangles=sum(x["triangles"] for x in after.values()),
                baseMaps=maps)


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[sys.argv.index("--") + 1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"])
    try:
        report.write_text(json.dumps(main(cfg)), encoding="utf-8")
    except Exception as error:
        report.write_text(json.dumps({"error": "".join(c for c in str(error) if c.isprintable())[:360]}), encoding="utf-8")
        raise
