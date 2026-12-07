"""Static Assets FBX: export and separately reopen one exact approved GLB."""
import hashlib
import json
import sys
from pathlib import Path

import bpy
sys.path.insert(0, str(Path(__file__).resolve().parent))
import validate_workflow as validator
from fbx import open_closed


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def open_glb(path):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    if "FINISHED" not in bpy.ops.import_scene.gltf(filepath=str(path)):
        raise ValueError("Blender could not open the approved asset GLB.")


def maps():
    used = set()
    for obj in bpy.context.scene.objects:
        if obj.type != "MESH":
            continue
        for index in {p.material_index for p in obj.data.polygons}:
            if index < len(obj.material_slots) and obj.material_slots[index].material:
                used.add(obj.material_slots[index].material)
    result = {}
    for mat in used:
        bsdf = validator.gltf_export_principled(mat)
        if not bsdf:
            raise ValueError(f"{mat.name} has no supported Principled shader.")
        for channel in ("Base Color", "Normal"):
            node = bsdf.inputs[channel].links[0].from_node if bsdf.inputs[channel].is_linked else None
            if channel == "Normal" and node and node.type == "NORMAL_MAP":
                socket = node.inputs["Color"]
                node = socket.links[0].from_node if socket.is_linked else None
            if node is None:
                continue
            if node.type != "TEX_IMAGE" or not node.image or not node.image.packed_file:
                raise ValueError(f"{mat.name}: {channel} is not a packed image.")
            result.setdefault(mat.name, {})[channel] = hashlib.sha256(
                bytes(node.image.packed_file.data)).hexdigest()
    return result


def ensure_static():
    if (bpy.data.actions or bpy.data.shape_keys or not any(o.type == "MESH" for o in bpy.context.scene.objects)
            or any(o.type not in ("MESH", "EMPTY") for o in bpy.context.scene.objects)):
        raise ValueError("Assets FBX is for static meshes without rigs, animation or morphs.")


def run(cfg):
    root = Path.cwd().resolve()
    src, dst = Path(cfg["input"]), Path(cfg["output"])
    if src != root / "approved.glb" or dst != root / "outputs" / "asset.fbx":
        raise ValueError("Expected fixed private paths.")
    if sha(src) != cfg["inputHash"]:
        raise ValueError("Approved asset bytes changed before exporting.")
    if cfg["mode"] == "generate-asset-fbx":
        open_glb(src)
        ensure_static()
        bpy.ops.object.select_all(action="SELECT")
        status = bpy.ops.export_scene.fbx(
            filepath=str(dst), use_selection=True, object_types={"EMPTY", "MESH"},
            axis_forward="-Z", axis_up="Y", global_scale=1.0, apply_unit_scale=False,
            bake_space_transform=False, use_triangles=True, bake_anim=False,
            path_mode="COPY", embed_textures=True, use_custom_props=False)
        if "FINISHED" not in status or not dst.is_file():
            raise ValueError("Blender did not write the asset FBX.")
        result = {"outputHash": sha(dst)}
    elif cfg["mode"] == "verify-asset-fbx":
        if sha(dst) != cfg["outputHash"]:
            raise ValueError("Staged FBX bytes changed before reimport.")
        observed, packed = {}, {}
        def load(path):
            path = Path(path)
            if path == src:
                open_glb(path)
            elif path == dst:
                packed.update(open_closed(dst, root / "isolated-fbx-media", max_pixels=192_000_000))
            else:
                raise ValueError("Unexpected verification source.")
            ensure_static()
            observed[path] = maps()
        validator.load = load
        a = validator.scene_snapshot(str(src), False, True, "final-source")
        b = validator.scene_snapshot(str(dst), False, True, "final-fbx-output")
        if not a["meshes"] or a["meshes"].keys() != b["meshes"].keys():
            raise ValueError("FBX reimport changed mesh parts or their names.")
        winding = {}
        matched = 0
        # A collection with an unchanged total must not hide a mesh-to-mesh
        # swap. Compare each face against its exact named model part.
        polygons, triangles, oriented = {}, {}, {}
        for dest, rows in ((polygons, a["polygons"]), (triangles, b["triangles"]),
                           (oriented, a["orientedTriangles"])):
            for row in rows:
                dest.setdefault(row["mesh"], []).append(row)
        if set(polygons) != set(triangles) or set(oriented) != set(polygons):
            raise ValueError("FBX reimport changed triangle ownership.")
        for name in sorted(polygons):
            matched += validator.triangle_correspondence(
                polygons[name], triangles[name], normal_tolerance=0.002, check_winding=True,
                oriented_triangles=oriented[name], winding_stats=winding, return_mapping=False)
        if observed[src] != observed[dst]:
            raise ValueError("FBX reimport changed a base-color or normal texture binding or its bytes.")
        if sha(dst) != cfg["outputHash"]:
            raise ValueError("FBX changed during read-back.")
        result = {"outputHash": cfg["outputHash"], "triangles": matched,
                  "winding": winding, "meshParts": sorted(a["meshes"]),
                  "cornerPositionsUvsNormalsMaterialsVerified": True,
                  "embeddedMapsByMaterial": observed[dst], "packedImages": packed["packedFileImages"],
                  "blenderReimported": True}
    else:
        raise ValueError("Unknown asset FBX operation.")
    if sha(src) != cfg["inputHash"]:
        raise ValueError("The exact source copy was modified.")
    return result


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"])
    try:
        payload = run(cfg)
        result = {"format": 1, "mode": cfg["mode"], "autoexec": "disabled",
                  "sourceHash": cfg["inputHash"], "blenderVersion": bpy.app.version_string, **payload}
    except Exception as error:
        report.write_text(json.dumps({"error": str(error)}), encoding="utf-8")
        raise
    report.write_text(json.dumps(result, allow_nan=False), encoding="utf-8")
