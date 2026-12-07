"""Independently reopen the rig export and prove all source surfaces survived."""
import hashlib
import json
from pathlib import Path
import struct
import sys

import bpy
from mathutils.kdtree import KDTree

sys.path.insert(0, str(Path(__file__).resolve().parent))
from preservation_fingerprint import material_graph_snapshot

POSITION_TOLERANCE = 0.000025
CORNER_TOLERANCE = 0.00001


def sha(path):
    with open(path, "rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def open_input(path, fbx=False):
    if fbx:
        bpy.ops.wm.read_factory_settings(use_empty=True)
        bpy.context.preferences.filepaths.use_scripts_auto_execute = False
        bpy.ops.import_scene.fbx(filepath=str(path), use_anim=False)
    else:
        bpy.ops.wm.open_mainfile(filepath=str(path), load_ui=False)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.context.view_layer.update()
    objects = list(bpy.context.scene.objects)
    if not objects or any(o.type != "MESH" or o.parent or o.animation_data or o.modifiers or o.constraints
                          or o.data.shape_keys or o.vertex_groups for o in objects):
        raise ValueError("Rig source must reopen as static mesh-only geometry, without a skeleton, weights or animations.")
    if bpy.data.actions or bpy.data.armatures:
        raise ValueError("A rig source must not carry an armature or animation datablock.")
    if fbx and (bpy.data.materials or bpy.data.images or any(o.data.materials for o in objects)):
        raise ValueError("Rig-source FBX contains unexpected texture or material data.")
    return {o.name: o for o in objects}


def read_surfaces(o, attributes):
    mesh = o.data
    if not mesh.polygons or any(len(f.vertices) != 3 for f in mesh.polygons):
        raise ValueError(f"{o.name}: expected the saved, fixed triangulation.")
    used = {v for f in mesh.polygons for v in f.vertices}
    edges = {tuple(sorted(e)) for f in mesh.polygons for e in f.edge_keys}
    if len(used) != len(mesh.vertices) or len(edges) != len(mesh.edges) or any(
        tuple(sorted(e.vertices)) not in edges for e in mesh.edges
    ):
        raise ValueError(f"{o.name}: loose vertices or edges would not be certified by triangle correspondence.")
    world = o.matrix_world.copy()
    positions = [tuple(world @ v.co) for v in mesh.vertices]
    layers = sorted(mesh.uv_layers, key=lambda a: a.name) if attributes else []
    normals = []
    uv = []
    if attributes:
        matrix = world.to_3x3().inverted().transposed()
        normals = [tuple((matrix @ n.vector).normalized()) for n in mesh.corner_normals]
        uv = [[tuple(co.uv) for co in layer.data] for layer in layers]
    records = []
    for f in mesh.polygons:
        material = mesh.materials[f.material_index] if f.material_index < len(mesh.materials) else None
        corners = []
        for loop_index, vertex in zip(f.loop_indices, f.vertices):
            p = positions[vertex]
            if attributes:
                n = normals[loop_index]
                t = tuple(v for coords in uv for v in coords[loop_index])
                p = (p, n, t)
            corners.append(p)
        records.append((tuple(corners), material.name if attributes and material else None))
    attrs = {
        "uvLayers": [layer.name for layer in layers],
        "activeUv": mesh.uv_layers.active.name if attributes and mesh.uv_layers.active else None,
        "renderUv": [layer.name for layer in layers if layer.active_render],
        "materials": [m.name if m else None for m in mesh.materials] if attributes else [],
    }
    return records, attrs, len(mesh.vertices)


def center(points):
    return tuple(sum(p[i] for p in points) / 3.0 for i in range(3))


def match_surface(source, actual, compare_attributes, label):
    if len(source) != len(actual):
        raise ValueError(f"{label}: triangle count changed ({len(source)} vs {len(actual)}).")
    tree = KDTree(len(source))
    for ix, (face, _) in enumerate(source):
        tree.insert(center([p[0] for p in face] if compare_attributes else face), ix)
    tree.balance()
    used = set()
    largest = 0.0
    for face, material in actual:
        coords = [c[0] for c in face] if compare_attributes else list(face)
        options = []
        for _, idx, _ in tree.find_range(center(coords), POSITION_TOLERANCE * 2):
            if idx in used:
                continue
            other, old_material = source[idx]
            if compare_attributes and material != old_material:
                continue
            for offset in range(3):
                pts = [other[(i + offset) % 3] for i in range(3)]
                original = [p[0] for p in pts] if compare_attributes else pts
                err = max(abs(a - b) for p, q in zip(coords, original) for a, b in zip(p, q))
                if err > POSITION_TOLERANCE:
                    continue
                if compare_attributes and (
                    any(abs(a - b) > CORNER_TOLERANCE for p, q in zip(face, pts)
                        for lhs, rhs in zip(p[1:], q[1:]) for a, b in zip(lhs, rhs))
                    or any(len(p[2]) != len(q[2]) for p, q in zip(face, pts))
                ):
                    continue
                options.append((err, idx))
        if not options:
            raise ValueError(f"{label}: a face lost its same-winding world-space match or corner data.")
        error, ix = min(options)
        largest = max(largest, error)
        used.add(ix)
    return largest


def oriented_hash(faces, attrs=True):
    # This digest is for the exact saved Blender baseline, not a claim that FBX
    # stores identical float encodings. Numeric tolerance is independently checked.
    records = []
    for rows, material in faces:
        corners = [tuple(v for k in c for v in k) if attrs else c for c in rows]
        order = min(tuple(corners[i:] + corners[:i]) for i in range(3))
        records.append((order, material or ""))
    h = hashlib.sha256()
    for corners, material in sorted(records):
        for corner in corners:
            h.update(struct.pack("<I", len(corner)))
            h.update(struct.pack("<" + "d" * len(corner), *corner))
        raw = material.encode("utf-8")
        h.update(struct.pack("<I", len(raw)))
        h.update(raw)
    return h.hexdigest()


def materials_for(objects):
    materials = {m.name: m for obj in objects.values() for m in obj.data.materials if m}
    return {name: material_graph_snapshot(m, False) for name, m in sorted(materials.items())}


def run(cfg):
    files = {k: Path(cfg[k]).resolve() for k in ("source", "baseline", "fbx")}
    expected = {"Atelier_" + g for g in cfg["groups"]}
    if len(expected) != len(cfg["groups"]) or len(set(files.values())) != 3:
        raise ValueError("Repeated group or same-file rig evidence.")
    for key, path in files.items():
        if sha(path) != cfg["hashes"][key]:
            raise ValueError(f"{key} does not match the reserved input hash.")
    source = open_input(files["source"])
    if set(source) != expected:
        raise ValueError("Saved fit grouping and actual meshes do not agree.")
    src_data = {k: read_surfaces(source[k], True) for k in expected}
    src_mat = materials_for(source)
    baseline = open_input(files["baseline"])
    if set(baseline) != expected:
        raise ValueError("Saved rig baseline lost a fitted mesh.")
    if materials_for(baseline) != src_mat:
        raise ValueError("Rig baseline materially changed a fitted shader graph or packed texture.")
    saved = {}
    groups = []
    max_delta = 0.0
    for name in sorted(expected):
        before, metadata, vertices = src_data[name]
        after, attrs, after_vertices = read_surfaces(baseline[name], True)
        if metadata != attrs or vertices != after_vertices:
            raise ValueError(f"{name}: saved baseline changed vertex, UV layer or material structure.")
        maximum = match_surface(before, after, True, name + " baseline")
        saved[name] = [(tuple(p[0] for p in f), None) for f, _ in after]
        groups.append({
            "name": name, "vertices": vertices, "triangles": len(after),
            "geometrySha256": oriented_hash(saved[name], False),
            "surfaceSha256": oriented_hash(after),
            "baselineMaxError": maximum,
            "uvLayers": attrs["uvLayers"], "activeUv": attrs["activeUv"], "materials": attrs["materials"],
        })
        max_delta = max(max_delta, maximum)
    fbx = open_input(files["fbx"], True)
    if set(fbx) != expected:
        raise ValueError("Reopened FBX group identities do not match the approved fit.")
    for g in groups:
        name = g["name"]
        geo, _, v = read_surfaces(fbx[name], False)
        error = match_surface(saved[name], geo, False, name + " FBX")
        max_delta = max(max_delta, error)
        g.update({"fbxVertices": v, "fbxMatchedTriangles": len(geo), "fbxMaxError": error})
    if any(sha(p) != cfg["hashes"][k] for k, p in files.items()):
        raise ValueError("Rig source or evidence changed during verification.")
    return {"schemaVersion": 1, "blenderVersion": bpy.app.version_string, "autoexec": "disabled",
            "sourceHash": cfg["hashes"]["source"], "baselineHash": cfg["hashes"]["baseline"],
            "fbxHash": cfg["hashes"]["fbx"], "groups": groups, "triangles": sum(g["triangles"] for g in groups),
            "maxPositionError": max_delta, "tolerance": POSITION_TOLERANCE,
            "reopenedFbx":True,"staticMeshOnly":True,"baselineSurfacesPreserved":True,
            "fbxGeometryPreserved":True,"meshMaterialsAndAnimationAbsent":True}


cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
report = Path(cfg["report"]).resolve()
if report.exists():
    raise ValueError("A rig verification report must be written to a new file.")
try:
    result = run(cfg)
except Exception as error:
    with report.open("x", encoding="utf-8") as handle:
        json.dump({"error": str(error)}, handle)
    raise
with report.open("x", encoding="utf-8") as handle:
    json.dump(result, handle, allow_nan=False)
