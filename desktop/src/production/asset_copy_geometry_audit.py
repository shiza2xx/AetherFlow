"""Audit position-only edits to one named static mesh in a verified working copy."""
from array import array
import json
import math
import sys
from pathlib import Path

import bpy

sys.path.insert(0, str(Path(__file__).resolve().parent))
from asset_working_copy import canonical_hash, open_glb, original_contract, seq_hash, sha, snapshot
from asset_copy_texture_audit import extra_state, safe_open


def object_mesh(name):
    obj = bpy.context.scene.objects.get(name)
    if obj is None or obj.type != "MESH":
        raise ValueError("No mesh object matches the exact selected name.")
    mesh = obj.data
    if sum(other.type == "MESH" and other.data == mesh for other in bpy.data.objects) != 1:
        raise ValueError("The chosen mesh is shared by other objects.")
    return mesh


def coordinates(mesh):
    values = array("f", [0.0]) * (3 * len(mesh.vertices))
    mesh.vertices.foreach_get("co", values)
    return values


def protected_state():
    state = extra_state()
    attributes = {}
    for value in state["objects"].values():
        del value["meshAttributes"]
    for mesh in bpy.data.meshes:
        values = {}
        for attr in mesh.attributes:
            if attr.name in ("position", ".select_vert", ".select_edge", ".select_poly") or attr.name.startswith((".uv_select_", ".uv_pin_")):
                continue
            fields = {
                "BOOLEAN": ("value", "b", 1), "INT": ("value", "i", 1),
                "INT8": ("value", "i", 1), "INT16_2D": ("value", "i", 2),
                "INT32_2D": ("value", "i", 2), "FLOAT": ("value", "f", 1),
                "FLOAT2": ("vector", "f", 2), "FLOAT_VECTOR": ("vector", "f", 3),
                "FLOAT_COLOR": ("color", "f", 4), "BYTE_COLOR": ("color", "f", 4),
            }
            if attr.data_type not in fields:
                raise ValueError(f"Unsupported mesh attribute type: {attr.data_type}.")
            values[attr.name] = (attr.domain, attr.data_type, seq_hash(attr.data, *fields[attr.data_type]))
        attributes[mesh.name] = values
    return state, attributes


def run(cfg):
    root = Path.cwd().resolve()
    glb = root / "approved.glb"
    baseline, working = root / "baseline.blend", root / "working.blend"
    inputs = ((glb, "inputHash"), (baseline, "baselineHash"), (working, "workingHash"))
    if any(sha(p) != cfg[k] for p, k in inputs):
        raise ValueError("A pinned geometry audit input changed.")
    open_glb(glb)
    live = snapshot()
    live_state = protected_state()
    live_sha = canonical_hash(live)
    if live["triangles"] > 250_000 or live_sha != cfg["sourceSceneSha256"]:
        raise ValueError("The package does not match the live static source.")
    original_contract(glb, live)
    name = cfg["objectName"]
    object_mesh(name)
    safe_open(root, "baseline")
    a = snapshot()
    if a != live or protected_state() != live_state:
        raise ValueError("Baseline BLEND does not independently match the approved GLB.")
    old_mesh = object_mesh(name)
    mesh_name = old_mesh.name
    before = coordinates(old_mesh)

    safe_open(root, "working")
    b = snapshot()
    mesh = object_mesh(name)
    if mesh.name != mesh_name or protected_state() != live_state:
        raise ValueError("Geometry audit rejected changes to objects, attributes or visibility.")
    if any(a[k] != b[k] for k in ("objects", "materials", "groups", "images", "triangles")):
        raise ValueError("Geometry audit rejected changes outside the selected mesh positions.")
    after = coordinates(mesh)
    if len(before) != len(after) or not all(math.isfinite(x) and abs(x) <= 1e9 for x in after):
        raise ValueError("Geometry audit rejected vertex count or invalid coordinates.")
    d2 = [sum((before[i+j]-after[i+j])**2 for j in range(3)) for i in range(0, len(before), 3)]
    changed = sum(d > 0 for d in d2)
    if not changed:
        raise ValueError("No vertex positions changed on the selected object.")
    # Evaluated normals may change because positions changed. Reset positions only
    # in the isolated process, then compare the resolved normal and topology proof.
    mesh.vertices.foreach_set("co", before)
    mesh.update()
    if snapshot() != a:
        raise ValueError("Geometry audit rejected changes to topology, UV, normals or other meshes.")
    if any(sha(p) != cfg[k] for p, k in inputs):
        raise ValueError("Geometry audit inputs changed during inspection.")
    return {"objectName": name, "meshName": mesh_name,
            "vertexCount": len(before)//3, "changedVertices": changed,
            "maxLocalDisplacement": math.sqrt(max(d2)),
            "baselineHash": cfg["baselineHash"], "workingHash": cfg["workingHash"],
            "sourceSceneSha256": live_sha,
            "protectedGeometryAndBindingsUnchanged": True}


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"])
    try:
        if cfg["mode"] != "audit-mesh-positions":
            raise ValueError("Unexpected geometry audit request.")
        result = {"format": 1, "mode": cfg["mode"], "autoexec": "disabled",
                  "sourceHash": cfg["inputHash"], "blenderVersion": bpy.app.version_string,
                  **run(cfg)}
    except Exception as error:
        report.write_text(json.dumps({"error": str(error)}), encoding="utf-8")
        raise
    report.write_text(json.dumps(result, allow_nan=False), encoding="utf-8")
