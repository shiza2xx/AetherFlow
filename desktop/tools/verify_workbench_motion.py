"""Independently reopen a GLB in Blender and compare evaluated mesh positions."""
from pathlib import Path
import math
import sys
import hashlib
import json

import bpy
from mathutils import Vector
from mathutils.kdtree import KDTree


def tree(points):
    t = KDTree(len(points))
    for i, p in enumerate(points):
        t.insert(p, i)
    t.balance()
    return t


def compare(source, report):
    data = json.loads(report.read_text(encoding="utf-8"))
    h = hashlib.sha256()
    with source.open("rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    assert h.hexdigest() == data["sha256"]
    bpy.ops.wm.read_factory_settings(use_empty=True)
    assert "FINISHED" in bpy.ops.import_scene.gltf(filepath=str(source))
    sc = bpy.context.scene
    fps = sc.render.fps / sc.render.fps_base
    rigs = [o for o in sc.objects if o.type == "ARMATURE"]
    helpers = {bone.custom_shape for rig in rigs for bone in rig.pose.bones if bone.custom_shape}
    meshes = [o for o in sc.objects if o.type == "MESH" and o not in helpers]
    assert sum(len(o.data.bones) for o in rigs) == data["bones"]
    assert any(o.animation_data and o.animation_data.action for o in rigs)
    compared = []
    for sample in data["samples"]:
        ms = sample["milliseconds"]
        frame = ms * 0.001 * fps
        sc.frame_set(math.floor(frame), subframe=frame - math.floor(frame))
        deps = bpy.context.evaluated_depsgraph_get()
        points, tris = [], 0
        for o in meshes:
            ev = o.evaluated_get(deps)
            mesh = ev.to_mesh()
            mesh.calc_loop_triangles()
            tris += len(mesh.loop_triangles)
            for v in mesh.vertices:
                x, y, z = ev.matrix_world @ v.co
                points.append(Vector((x, z, -y)))  # Blender Z up to glTF Y up.
            ev.to_mesh_clear()
        assert tris == data["triangles"], (tris, data["triangles"], [(o.name,len(o.data.polygons)) for o in meshes])
        sampled = list(map(Vector, sample["positions"]))
        blender_tree, native_tree = tree(points), tree(sampled)
        error = max(max(blender_tree.find(p)[2] for p in sampled),
                    max(native_tree.find(p)[2] for p in points))
        assert error < 0.0001, (ms, fps, frame, error)
        compared.append({"milliseconds":ms,"positionErrorMetres":error,"triangles":tris})
    print(json.dumps({"blenderFps":fps,"compared":compared}))


if __name__ == "__main__":
    source, report = sys.argv[sys.argv.index("--")+1:]
    compare(Path(source).resolve(), Path(report).resolve())
