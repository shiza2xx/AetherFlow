"""Convert one static, closed FBX into a production GLB without merging meshes."""
import hashlib
import json
import math
import sys
from pathlib import Path

import bpy
from bpy_extras.node_shader_utils import PrincipledBSDFWrapper

sys.path.insert(0, str(Path(__file__).resolve().parent))
from fbx import open_closed

# The Workbench keeps its small preview cap. A production import allows up
# to eleven unique 4096² maps while retaining the same byte/header guards.
INPUT_PIXELS = 192_000_000


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def inventory(label="FBX"):
    if (bpy.data.actions or bpy.data.shape_keys or
            any(o.type not in {"EMPTY", "MESH"} for o in bpy.context.scene.objects)):
        raise ValueError(f"This slot accepts static mesh {label}; use the rig return step for animated/rigged files.")
    result = {}
    for obj in bpy.context.scene.objects:
        if obj.type != "MESH":
            continue
        mesh = obj.data
        mesh.calc_loop_triangles()
        if not mesh.loop_triangles:
            raise ValueError(f"A named {label} part has no mesh surface.")
        name = obj.name
        if name != name.strip() or any(ord(c)<32 or ord(c)==127 for c in name):
            raise ValueError(f"Unsupported {label} part name.")
        if mesh.has_custom_normals and len(mesh.corner_normals) != len(mesh.loops):
            raise ValueError(f"Malformed {label} corner normals.")
        bounds = [[math.inf]*3, [-math.inf]*3]
        used = {vertex for tri in mesh.loop_triangles for vertex in tri.vertices}
        for vi in used:
            point = obj.matrix_world @ mesh.vertices[vi].co
            if not all(math.isfinite(x) for x in point):
                raise ValueError("A mesh part has a non-finite world coordinate.")
            for i, x in enumerate(point):
                bounds[0][i] = min(bounds[0][i], x)
                bounds[1][i] = max(bounds[1][i], x)
        materials = {}
        for tri in mesh.loop_triangles:
            mi = tri.material_index
            materials[mi] = materials.get(mi, 0) + 1
        # Compare actual material assignments, not unused Blender slots.
        # The glTF exporter can reorder slots or assign a default material.
        faces = {}
        for mi, count in materials.items():
            mat = mesh.materials[mi] if mi < len(mesh.materials) else None
            rgba = PrincipledBSDFWrapper(mat, is_readonly=True).base_color_texture if mat else None
            image_dims = tuple(rgba.image.size) if rgba and rgba.image else None
            key = "" if not mat else mat.name
            prior = faces.setdefault(key, {"triangles": 0, "baseColorImageSize": image_dims})
            prior["triangles"] += count
        result[name] = dict(triangles=len(mesh.loop_triangles), uvLayers=len(mesh.uv_layers),
                            bounds=bounds, materials=faces)
    if not result or len(result) > 256 or sum(x["triangles"] for x in result.values()) > 750_000:
        raise ValueError(f"{label} must contain 1–256 parts and at most 750,000 triangles.")
    return result


def compare(before, after, label="FBX"):
    if set(before) != set(after):
        raise ValueError(f"{label} conversion changed the names or count of the separate mesh parts.")
    for name, a in before.items():
        b = after[name]
        if (a["triangles"] != b["triangles"] or a["uvLayers"] != b["uvLayers"]
                or a["materials"] != b["materials"]
                or any(abs(x-y) > max(1e-5, abs(x)*1e-5)
                       for aa, bb in zip(a["bounds"], b["bounds"])
                       for x, y in zip(aa, bb))):
            raise ValueError(f"{label} conversion changed geometry, UV presence or material coverage: " + name)


def main():
    cfg = json.loads(Path(sys.argv[sys.argv.index("--") + 1]).read_text(encoding="utf-8"))
    src, dst = Path(cfg["input"]), Path(cfg["output"])
    if sha(src) != cfg["inputHash"]:
        raise ValueError("Selected FBX bytes changed before import.")
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    media = open_closed(src, src.parent / "embedded-media", max_pixels=INPUT_PIXELS)
    before = inventory()
    if "FINISHED" not in bpy.ops.export_scene.gltf(
            filepath=str(dst), export_format="GLB", export_animations=False,
            export_skins=False, export_morph=False, export_cameras=False, export_lights=False):
        raise ValueError("Blender could not write the production GLB.")
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    if "FINISHED" not in bpy.ops.import_scene.gltf(filepath=str(dst)):
        raise ValueError("Blender could not reopen the production GLB.")
    after = inventory()
    compare(before, after)
    if sha(src) != cfg["inputHash"]:
        raise ValueError("Selected FBX bytes changed during import.")
    proof = dict(format=1, mode=cfg["mode"], sourceHash=cfg["inputHash"],
                 outputHash=sha(dst), autoexec="disabled", blenderVersion=bpy.app.version_string,
                 reopened=True, meshes=len(after), triangles=sum(x["triangles"] for x in after.values()),
                 embeddedImages=media["packedFileImages"], parts=after)
    Path(cfg["report"]).write_text(json.dumps(proof), encoding="utf-8")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        cfg = json.loads(Path(sys.argv[sys.argv.index("--") + 1]).read_text(encoding="utf-8"))
        clean = "".join(c for c in str(error) if c.isprintable())[:360]
        Path(cfg["report"]).write_text(json.dumps({"error": clean}), encoding="utf-8")
        raise
