"""Limit weight influences on a copy, then independently prove the exact edit."""
import json
import struct
import sys
from pathlib import Path

import bpy

sys.path.insert(0, str(Path(__file__).resolve().parent))
from guided_surface_tools import group_surface_signature
from preservation_fingerprint import animation_fingerprint, material_graph_snapshot
from stage13_verify import active_materials, inspect_skin, read_blend, sha

LIMIT = 4


def model(path):
    objects = read_blend(path)
    skin = inspect_skin(objects)
    meshes = [o for o in objects if o.type == "MESH"]
    active_materials(meshes)  # packed connected image payloads and used slots
    materials = {m.name: m for o in meshes for m in o.data.materials if m}
    state = {
        "geometry": skin["localGeometryHash"],
        "animationAndSkeleton": animation_fingerprint()["fingerprint"],
        "worldAndHierarchy": {o.name: [o.type, o.parent.name if o.parent else None, [list(row) for row in o.matrix_world]]
                              for o in objects},
        "surfaces": {o.name: group_surface_signature(o) for o in meshes},
        "materials": {n: material_graph_snapshot(m, False) for n, m in sorted(materials.items())},
        "bindings": {o.name: {
            "modifiers": [{"name": mod.name, "rig": mod.object.name, "groups": mod.use_vertex_groups,
                           "envelopes": mod.use_bone_envelopes, "preserveVolume": mod.use_deform_preserve_volume,
                           "mask": mod.vertex_group, "invert": mod.invert_vertex_group,
                           "viewport": mod.show_viewport, "render": mod.show_render}
                          for mod in o.modifiers],
            "groups": [g.name for g in o.vertex_groups],
        } for o in meshes},
    }
    return objects, meshes, skin, state


def read_weights(meshes):
    result = {}
    for obj in meshes:
        groups = [g.name for g in obj.vertex_groups]
        # Include explicit zero assignments so untouched means the whole row.
        result[obj.name] = [{groups[g.group]: g.weight for g in v.groups} for v in obj.data.vertices]
    return result


def f32(n):
    return struct.unpack("<f", struct.pack("<f", n))[0]


def expected_weights(before):
    expected = {}
    changed = {}
    for name, rows in before.items():
        out = []
        changed_indices = []
        for i, row in enumerate(rows):
            active = [g for g, w in row.items() if w > 0]
            if len(active) <= LIMIT:
                out.append(row)
                continue
            kept = sorted(active, key=lambda g: (-row[g], g))[:LIMIT]
            total = sum(row[g] for g in kept)
            out.append({g: f32(row[g] / total) for g in kept})
            changed_indices.append(i)
        expected[name] = out
        changed[name] = changed_indices
    return expected, changed


def audit_rows(observed, expected):
    if observed.keys() != expected.keys():
        raise ValueError("Reopened meshes do not match the reviewed input.")
    for name, rows in expected.items():
        actual = observed[name]
        if len(actual) != len(rows):
            raise ValueError(f"{name}: vertex count changed while editing weights.")
        for i, (row, want) in enumerate(zip(actual, rows)):
            if row != want:
                raise ValueError(f"{name}: reopened vertex {i} does not match the exact expected weight row.")


def export_rest_preview(objects, output):
    if output.exists():
        raise ValueError("Preview path already exists.")
    bpy.ops.object.select_all(action="DESELECT")
    for obj in objects:
        obj.hide_set(False)
        obj.select_set(True)
        if obj.type == "ARMATURE":
            obj.data.pose_position = "REST"
    bpy.context.view_layer.update()
    result = bpy.ops.export_scene.gltf(
        filepath=str(output), export_format="GLB", use_selection=True,
        export_animations=False, export_skins=True, export_all_influences=True, export_morph=False,
    )
    if "FINISHED" not in result or not output.is_file():
        raise ValueError("The audited rig did not produce a rest-pose preview.")


def run(cfg):
    source, output = (Path(cfg[k]).resolve() for k in ("input", "output"))
    if sha(source) != cfg["inputHash"] or cfg["cap"] != LIMIT:
        raise ValueError("Wrong weight source or unapproved influence limit.")
    objects, meshes, before_skin, before_state = model(source)
    raw = read_weights(meshes)
    expected, changed = expected_weights(raw)
    count = sum(map(len, changed.values()))
    mode, choice = cfg["mode"], cfg["choice"]
    if choice not in ("cap","keep") or (choice == "cap") != (count > 0):
        raise ValueError("Choose cleanup only above four influences; keep requires every row already within four.")
    if mode == "apply":
        if choice != "cap" or output == source or output.exists() or any(o.data.users != 1 for o in meshes):
            raise ValueError("Cleanup needs a new, unshared mesh copy and a real over-limit row.")
        for obj in meshes:
            for index in changed[obj.name]:
                # Assign all retained groups with exact roundoff, and drop only
                # excess entries in the selected row. No topology/bone edits.
                want = expected[obj.name][index]
                for name in raw[obj.name][index]:
                    group = obj.vertex_groups[name]
                    if name in want:
                        group.add([index], want[name], "REPLACE")
                    else:
                        group.remove([index])
        audit_rows(read_weights(meshes), expected)
        bpy.ops.wm.save_as_mainfile(filepath=str(output), check_existing=False)
        if sha(source) != cfg["inputHash"]:
            raise ValueError("Managed source changed while saving a weight candidate.")
        return {"sourceHash": cfg["inputHash"], "outputHash": sha(output), "changedVertices": count}
    if mode != "audit":
        raise ValueError("Unsupported weights operation.")
    if sha(output) != cfg["outputHash"] or ((output != source) != (choice == "cap")):
        raise ValueError("Independent audit received the wrong weight candidate.")
    # Even an unchanged decision reopens and audits the exact same source.
    objects, meshes, after_skin, after_state = model(output)
    if before_state != after_state:
        raise ValueError("Reopened weight candidate changed a non-weight property.")
    audit_rows(read_weights(meshes), expected)
    if not 1 <= after_skin["maxInfluences"] <= LIMIT:
        raise ValueError("Reopened weights did not satisfy the selected influence limit.")
    preview = Path(cfg["preview"]).resolve()
    if preview in (source, output):
        raise ValueError("Preview path must be independent of both managed BLENDs.")
    export_rest_preview(objects, preview)
    if sha(source) != cfg["inputHash"] or sha(output) != cfg["outputHash"]:
        raise ValueError("BLEND changed during independent weight audit.")
    return {"sourceHash": cfg["inputHash"], "outputHash": cfg["outputHash"], "previewHash": sha(preview),
            "choice": choice, "cap": LIMIT, "changedVertices": count, "vertices": before_skin["vertices"],
            "triangles": before_skin["triangles"], "bones": before_skin["bones"],
            "beforeMax": before_skin["maxInfluences"], "afterMax": after_skin["maxInfluences"],
            "maxWeightError": after_skin["maxWeightError"], "beforeRigCoreSha256": before_skin["rigCoreHash"],
            "afterRigCoreSha256": after_skin["rigCoreHash"], "reopened": True, "nonWeightStatePreserved": True,
            "exactWeightRowsVerified": True, "untouchedRowsPreserved": True, "previewIsRestPose": True,
            "deformationQualityVerified": False}


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"]).resolve()
    if report.exists():
        raise ValueError("Weight-candidate report already exists.")
    try:
        result = run(cfg)
        result.update({"format": 1, "mode": cfg["mode"], "autoexec": "disabled", "blenderVersion": bpy.app.version_string})
    except Exception as error:
        with report.open("x", encoding="utf-8") as handle:
            json.dump({"error": str(error)}, handle)
        raise
    with report.open("x", encoding="utf-8") as handle:
        json.dump(result, handle, allow_nan=False)
