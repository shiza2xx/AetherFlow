"""Generate and independently audit an explicit map replacement on a rig copy."""
import hashlib
import json
from pathlib import Path
import sys

import bpy

sys.path.insert(0, str(Path(__file__).resolve().parent))
from guided_surface_tools import group_surface_signature, rig_signature
from preservation_fingerprint import material_graph_snapshot
from stage13_verify import active_materials, inspect_skin, read_blend, sha
from texture_graph import color_image, surface_shader, tangent_map


def graph(material):
    snapshot = material_graph_snapshot(material, False)
    return snapshot


def texture_slots(materials):
    targets = []
    for m in sorted(materials, key=lambda a: a.name):
        shader = surface_shader(m)
        if not shader:
            continue
        tree = m.node_tree
        found = []
        base = shader.inputs.get("Base Color")
        if base and len(base.links) == 1:
            found.append(("base-color", base.links[0]))
        normal = shader.inputs.get("Normal")
        if normal and len(normal.links) == 1:
            normal_node = tangent_map(normal.links[0])
            if normal_node:
                color = normal_node.inputs.get("Color")
                if color and len(color.links) == 1:
                    found.append(("normal", color.links[0]))
        for role, link in found:
            node = color_image(link)
            # A node shared with alpha/roughness or another map is deliberately
            # not a single-channel repair target.
            if not node or sum(
                len(o.links) for o in node.outputs
            ) != 1:
                continue
            image = node.image
            if not image or not image.packed_file or image.source != "FILE":
                continue
            if role == "normal" and image.colorspace_settings.name != "Non-Color":
                continue
            width, height = image.size
            if not 1 <= width <= 8192 or not 1 <= height <= 8192:
                continue
            index = next(i for i, n in enumerate(tree.nodes) if n == node)
            targets.append({"material": m.name, "channel": role, "node": node.name, "index": index,
                "width": width, "height": height, "colorSpace": image.colorspace_settings.name,
                "payloadSha256": hashlib.sha256(bytes(image.packed_file.data)).hexdigest()})
    return targets


def read_checked(path, check_skin=True, opener=read_blend):
    objects = opener(path)
    meshes = [o for o in objects if o.type == "MESH"]
    active_materials(meshes)  # checks assignments and packed connected image payloads
    materials = {m.name: m for o in meshes for m in o.data.materials if m}
    snapshots = {name: graph(m) for name, m in sorted(materials.items())}
    # The packed rig stage can leave unused images in the project; the manifest
    # covers every used mesh material and all connected packed maps.
    if not snapshots or len(snapshots) > 512:
        raise ValueError("Missing or excessive mesh material manifest.")
    if not any(node.get("image", {}).get("payloadSHA256")
               for v in snapshots.values() for node in v["nodes"] if node.get("image")):
        raise ValueError("The rig has no connected, verifiable packed map.")
    return objects, meshes, materials, snapshots, inspect_skin(objects) if check_skin else None


def preserved_state(objects, meshes, skin):
    return {"skin": skin, "rigWorldHash": rig_signature(objects),
            "transforms": {o.name: [o.parent.name if o.parent else None,
                            [list(row) for row in o.matrix_world]] for o in objects},
            "surfaces": {o.name: group_surface_signature(o) for o in meshes}}


def identities(target):
    return {k: target[k] for k in ("material", "channel", "node", "index", "width", "height", "colorSpace")}


def find_target(targets, selected):
    match = [a for a in targets if identities(a) == identities(selected)]
    if len(match) != 1:
        raise ValueError("The selected texture socket is not an unambiguous supported map.")
    return match[0]


def run(cfg):
    source = Path(cfg["input"]).resolve()
    if sha(source) != cfg["inputHash"]:
        raise ValueError("Texture source digest changed.")
    scoped = cfg["mode"] == "workbench-scoped-audit"
    opener = read_blend
    if scoped:
        from scoped_texture_capture import evidence, open_packed
        from scoped_texture_policy import compare, exact_targets
        targets = cfg.get("targetObjects")
        exact_targets(targets)
        operation = cfg.get("operationId")
        if not isinstance(operation, str) or len(operation) != 64 or any(c not in "0123456789abcdef" for c in operation):
            raise ValueError("A scoped texture audit requires its exact Workbench operation ID.")
        opener = open_packed
    objects, meshes, materials, before, skin = read_checked(source, cfg["mode"] != "scan", opener)
    scoped_before = evidence(objects) if scoped else None
    slots = texture_slots(materials.values())
    if cfg["mode"] == "scan":
        return {"sourceHash": cfg["inputHash"], "targets": slots}
    output = Path(cfg["output"]).resolve()
    if cfg["mode"] == "apply":
        if output == source or output.exists():
            raise ValueError("Replacement must save a new Blender candidate.")
        png = Path(cfg["png"]).resolve()
        target = find_target(slots, cfg["target"])
        if target != cfg["target"] or sha(png) != cfg["pngHash"] or target["payloadSha256"] == cfg["pngHash"]:
            raise ValueError("Wrong or unchanged replacement PNG, or stale texture selection.")
        m = materials[target["material"]]
        node = m.node_tree.nodes[target["node"]]
        image = bpy.data.images.load(str(png), check_existing=False)
        image.colorspace_settings.name = target["colorSpace"]
        if tuple(image.size) != (target["width"], target["height"]):
            raise ValueError("The replacement must have the exact saved map dimensions.")
        image.name = "AetherFlow_" + cfg["pngHash"][:16]
        image.pack()
        if not image.packed_file or hashlib.sha256(bytes(image.packed_file.data)).hexdigest() != cfg["pngHash"]:
            raise ValueError("Blender did not pack the exact replacement PNG.")
        node.image = image
        bpy.ops.wm.save_as_mainfile(filepath=str(output), check_existing=False)
        if sha(source) != cfg["inputHash"]:
            raise ValueError("Texture source changed while saving.")
        return {"sourceHash": cfg["inputHash"], "outputHash": sha(output), "target": target}
    if cfg["mode"] not in ("audit", "workbench-audit", "workbench-scoped-audit"):
        raise ValueError("Unsupported texture operation.")
    original = preserved_state(objects, meshes, skin)
    repaired = cfg.get("target") is not None
    workbench = scoped or cfg["mode"] == "workbench-audit"
    changes = []
    scoped_report = {}
    if workbench:
        if output == source or sha(output) != cfg["outputHash"] or cfg["outputHash"] == cfg["inputHash"]:
            raise ValueError("Workbench correction must be a different, exact Blender file.")
        objects, meshes, materials, after, out_skin = read_checked(output, opener=opener)
        scoped_after = evidence(objects) if scoped else None
        if preserved_state(objects, meshes, out_skin) != original:
            raise ValueError("Workbench correction changed geometry, UVs, rig, weights, transforms or animations.")
        after_slots = { (a["material"], a["channel"]): a for a in texture_slots(materials.values()) }
        for a in slots:
            b = after_slots.get((a["material"], a["channel"]))
            if b is None or identities(a) != identities(b) or a == b:
                continue
            material, index = a["material"], a["index"]
            change = {"before": a, "after": b}
            if scoped:
                change["imageBefore"] = before[material]["nodes"][index]["image"]["name"]
                change["imageAfter"] = after[material]["nodes"][index]["image"]["name"]
            before[material]["nodes"][index]["image"] = None
            after[material]["nodes"][index]["image"] = None
            changes.append(change)
        if not changes or before != after:
            raise ValueError("Only packed Base Color and tangent Normal maps in their original sockets may change.")
        if scoped:
            changed_objects = compare(scoped_before, scoped_after, targets, changes)
            scoped_report = {"operationId": operation, "targetObjects": targets, "changedObjects": changed_objects,
                             "protectedObjectsVerified": True, "packedOnlyVerified": True}
    elif repaired:
        selected = find_target(slots, cfg["target"])
        if selected != cfg["target"] or output == source or sha(output) != cfg["outputHash"]:
            raise ValueError("The repair audit received a stale map or changed Blender candidate.")
        objects, meshes, materials, after, out_skin = read_checked(output)
        if preserved_state(objects, meshes, out_skin) != original:
            raise ValueError("Texture replacement changed geometry, UVs, rig, weights, transforms or animations.")
        changed = find_target(texture_slots(materials.values()), selected)
        if changed.get("payloadSha256") != cfg["pngHash"] or changed == selected:
            raise ValueError("The reopened target has the wrong packed PNG.")
        a = before[selected["material"]]["nodes"][selected["index"]]["image"]
        b = after[selected["material"]]["nodes"][selected["index"]]["image"]
        if a["colorspace"] != b["colorspace"] or a["size"] != b["size"] or not b["packed"]:
            raise ValueError("Texture storage, size or color space changed unexpectedly.")
        before[selected["material"]]["nodes"][selected["index"]]["image"] = None
        after[selected["material"]]["nodes"][selected["index"]]["image"] = None
        if before != after:
            raise ValueError("A map other than the selected image or a material link changed.")
    elif output != source or cfg["inputHash"] != cfg["outputHash"]:
        raise ValueError("An audited keep-current decision cannot substitute another model.")
    if cfg.get("maskedPayloadEvidence") is True:
        if not scoped or not 1 <= len(changes) <= 8:
            raise ValueError("Export packed audit evidence only for a bounded scoped return.")
        total = 0
        for i, change in enumerate(changes):
            row = change["after"]
            mat = materials[row["material"]]
            node = mat.node_tree.nodes.get(row["node"])
            image = node.image if node else None
            if not image or not image.packed_file:
                raise ValueError("A returned map has no exact packed bytes.")
            payload = bytes(image.packed_file.data)
            total += len(payload)
            if total > 100 * 1024 * 1024 or len(payload) > 64 * 1024 * 1024 or hashlib.sha256(payload).hexdigest() != row["payloadSha256"]:
                raise ValueError("Returned packed texture bytes changed or exceed the audit limit.")
            leaf = "masked-return-%02d.bin" % i
            with (output.parent / leaf).open("xb") as stream:
                stream.write(payload)
            change["packedBytes"] = {"file": leaf, "bytes": len(payload), "sha256": row["payloadSha256"]}
    preview = Path(cfg["preview"]).resolve()
    if preview.exists() or preview in (output, source):
        raise ValueError("Preview path must be a new independent file.")
    bpy.ops.object.select_all(action="DESELECT")
    for obj in objects:
        obj.hide_set(False)
        obj.select_set(True)
        if obj.type == "ARMATURE":
            obj.data.pose_position = "REST"
    bpy.context.view_layer.update()
    result = bpy.ops.export_scene.gltf(
        filepath=str(preview), export_format="GLB", use_selection=True,
        export_animations=False, export_skins=True, export_all_influences=True, export_morph=False,
    )
    if "FINISHED" not in result or not preview.is_file() or sha(source) != cfg["inputHash"] or sha(output) != cfg["outputHash"]:
        raise ValueError("Texture audit input or preview did not verify.")
    return {**scoped_report, "sourceHash": cfg["inputHash"], "outputHash": cfg["outputHash"], "previewHash": sha(preview),
            "choice": "workbench" if workbench else ("replaced" if repaired else "keep"), "changedMaps": changes, "selected": cfg.get("target"),
            "mapSha256": cfg.get("pngHash"), "triangles": skin["triangles"], "bones": skin["bones"],
            "geometryUvAndRigPreserved": True, "otherMaterialGraphsPreserved": True,
            "packedPbrVerified": True, "reopened": True, "previewIsRestPose": True,
            "deformationQualityVerified": False}


cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
report = Path(cfg["report"]).resolve()
if report.exists():
    raise ValueError("Texture operation report already exists.")
try:
    result = run(cfg)
    result.update({"format": 1, "mode": cfg["mode"], "autoexec": "disabled", "blenderVersion": bpy.app.version_string})
except Exception as error:
    with report.open("x", encoding="utf-8") as handle:
        json.dump({"error": str(error)}, handle)
    raise
with report.open("x", encoding="utf-8") as handle:
    json.dump(result, handle, allow_nan=False)
