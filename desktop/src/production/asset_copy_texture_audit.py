"""Read-only, targeted packed-texture audit of an editable asset BLEND."""
import json
import struct
import sys
from pathlib import Path

import bpy

sys.path.insert(0, str(Path(__file__).resolve().parent))
from asset_working_copy import canonical_hash, open_glb, original_contract, sha, snapshot
from preflight import inspect_closed


def image_guard():
    total = 0

    def guard(f, length):
        nonlocal total
        start = f.tell()
        if not 16 <= length <= 64 * 1024 * 1024:
            raise ValueError("A packed texture exceeds the bounded audit size.")
        head = f.read(min(length, 28))
        if head[:8] == b"\x89PNG\r\n\x1a\n" and head[8:16] == b"\x00\x00\x00\x0dIHDR":
            w, h = struct.unpack_from(">II", head, 16)
            if head[24] != 8:
                raise ValueError("Only 8-bit packed PNG textures are audited.")
        elif head[:2] == b"\xff\xd8":
            f.seek(start + 2)
            limit = start + length
            w = h = 0
            for _ in range(4096):
                if f.tell() + 4 > limit or f.read(1) != b"\xff":
                    break
                mark = f.read(1)
                while mark == b"\xff" and f.tell() < limit:
                    mark = f.read(1)
                if mark in (b"\xda", b"\xd9", b""):
                    break
                size = struct.unpack(">H", f.read(2))[0]
                if size < 2 or f.tell()+size-2 > limit:
                    break
                if mark in (b"\xc0", b"\xc1", b"\xc2") and size >= 8:
                    bits, h, w = struct.unpack(">BHH", f.read(5))
                    if bits != 8:
                        raise ValueError("Only 8-bit packed JPEG textures are audited.")
                    break
                f.seek(size-2, 1)
        else:
            raise ValueError("Audit only opens self-contained packed PNG/JPEG bitmaps.")
        total += w*h
        if not (1 <= w <= 8192 and 1 <= h <= 8192 and w*h <= 16_777_216
                and total <= 64 * 1024 * 1024):
            raise ValueError("Packed texture size exceeds the audit pixel budget.")
    return guard


def safe_open(root, name):
    raw = root / f"{name}.blend"
    decoded = root / f"{name}-checked.blend"
    facts = inspect_closed(raw, decoded, image_guard())
    if facts["driverListsDisabled"]:
        raise ValueError("Working-copy audit does not accept Blender drivers.")
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    if "FINISHED" not in bpy.ops.wm.open_mainfile(filepath=str(decoded), load_ui=False, use_scripts=False):
        raise ValueError(f"Blender refused the checked {name} file.")
    if bpy.app.autoexec_fail or any(getattr(bpy.data, name) for name in
            ("libraries", "cache_files", "movieclips", "sounds", "volumes", "textures")):
        raise ValueError("A BLEND contains unsupported media, external dependencies or execution state.")
    for name in ("objects", "meshes", "materials", "node_groups", "scenes", "worlds"):
        if any(getattr(block, "animation_data", None) for block in getattr(bpy.data, name)):
            raise ValueError("Texture-only audit does not accept animation data.")
    if (len(bpy.data.scenes) != 1 or len(bpy.context.scene.objects) > 2048
            or len(bpy.data.materials) > 512 or len(bpy.data.images) > 64
            or sum(len(m.loops) for m in bpy.data.meshes) > 750_000):
        raise ValueError("Expected one bounded static asset scene.")


def extra_state():
    # Scene/display settings that could otherwise hide or change the asset
    # without changing its core mesh buffers.
    named = {}
    scene = bpy.context.scene
    for o in scene.objects:
        if o.constraints or o.modifiers or o.vertex_groups or o.instance_type != "NONE":
            raise ValueError("Unexpected constraint, modifier, vertex group or collection instance.")
        named[o.name] = {
            "collections": sorted(c.name for c in o.users_collection),
            "hide": [o.hide_render, o.hide_viewport, o.hide_get()],
            "visibleRays": [o.visible_camera, o.visible_diffuse, o.visible_glossy,
                            o.visible_transmission, o.visible_volume_scatter, o.visible_shadow],
            "meshAttributes": sorted((a.name, a.domain, a.data_type) for a in o.data.attributes)
                if o.type == "MESH" else [],
        }
    collections = {c.name: {
        "children": sorted(x.name for x in c.children),
        "objects": sorted(x.name for x in c.objects),
        "hide": [c.hide_render, c.hide_viewport],
    } for c in list(bpy.data.collections)+[scene.collection]}
    return {"objects": named, "collections": collections}


def strict_target(cfg, data):
    material = bpy.data.materials.get(cfg["material"])
    if material is None:
        raise ValueError("The exact selected material is absent.")
    matches = [n for n in material.node_tree.nodes if n.type == "TEX_IMAGE"
               and n.image and data["images"][n.image.name]["data"] == cfg["imageHash"]]
    if len(matches) != 1:
        raise ValueError("Selected packed image is ambiguous on the exact material.")
    tex = matches[0]
    image = tex.image
    for owner in list(bpy.data.materials) + list(bpy.data.worlds) + list(bpy.data.node_groups):
        tree = owner if isinstance(owner, bpy.types.NodeTree) else owner.node_tree
        if tree and any(n.type == "TEX_IMAGE" and n.image == image and n != tex for n in tree.nodes):
            raise ValueError("The texture is shared by another binding; it cannot be scoped safely.")
    links = [link for output in tex.outputs for link in output.links]
    principled = [n for n in material.node_tree.nodes if n.type == "BSDF_PRINCIPLED"]
    if len(principled) != 1 or not links:
        raise ValueError("The selected shader route is ambiguous.")
    shader = principled[0]
    outputs = [link for output in shader.outputs for link in output.links]
    if (len(outputs) != 1 or outputs[0].to_node.type != "OUTPUT_MATERIAL"
            or outputs[0].to_socket.name != "Surface"):
        raise ValueError("The selected material has an unsupported output route.")
    if cfg["channel"] == "baseColor":
        if not any(l.to_node == shader and l.to_socket.name == "Base Color"
                   and l.from_socket.name == "Color" for l in links) or any(
            l.to_node != shader or (l.from_socket.name, l.to_socket.name)
            not in {("Color", "Base Color"), ("Alpha", "Alpha")} for l in links
        ):
            raise ValueError("The Base Color image is used by another or unsupported shader channel.")
    elif cfg["channel"] == "normal":
        node = links[0].to_node
        downstream = [l for port in node.outputs for l in port.links]
        if (len(links) != 1 or links[0].from_socket.name != "Color" or node.type != "NORMAL_MAP"
                or links[0].to_socket.name != "Color" or len(downstream) != 1
                or downstream[0].to_node != shader or downstream[0].to_socket.name != "Normal"):
            raise ValueError("The selected normal map is used by another or unsupported shader channel.")
    else:
        raise ValueError("Only the selected Base Color or Normal channel is audited.")
    affected = sorted(o.name for o in bpy.context.scene.objects if o.type == "MESH"
                      and any(o.material_slots[i].material == material
                              for i in {p.material_index for p in o.data.polygons} if i < len(o.material_slots)))
    if not affected:
        raise ValueError("No mesh faces use the selected material.")
    return image, affected


def run(cfg):
    root = Path.cwd().resolve()
    glb = root / "approved.glb"
    baseline, working = root / "baseline.blend", root / "working.blend"
    for path, key in ((glb, "inputHash"), (baseline, "baselineHash"), (working, "workingHash")):
        if sha(path) != cfg[key]:
            raise ValueError("A pinned audit input changed.")
    open_glb(glb)
    live = snapshot()
    if live["triangles"] > 250_000:
        raise ValueError("Source exceeds the static audit triangle budget.")
    live_sha = canonical_hash(live)
    if live_sha != cfg["sourceSceneSha256"]:
        raise ValueError("The working copy does not match the live approved source snapshot.")
    expected = original_contract(glb, live)
    expected_binding = expected.get(cfg["material"], {}).get(cfg["channel"])
    if expected_binding != {"sha256": cfg["imageHash"], "texCoord": cfg["texCoord"]}:
        raise ValueError("The selected image and UV do not match the original GLB binding.")
    safe_open(root, "baseline")
    a = snapshot()
    if a != live:
        raise ValueError("Baseline BLEND does not independently match the approved GLB.")
    protected = extra_state()
    original, affected = strict_target(cfg, a)
    name = original.name
    original_pixels = bytes(original.packed_file.data)
    safe_open(root, "working")
    b = snapshot()
    for part in ("objects", "meshes", "materials", "groups", "triangles"):
        if b[part] != a[part]:
            raise ValueError(f"Texture-only audit rejected changes to {part}.")
    if extra_state() != protected:
        raise ValueError("Texture-only audit rejected changes to visibility, collections or mesh attributes.")
    if set(a["images"]) != set(b["images"]):
        raise ValueError("Texture-only audit rejected image additions, removal or renaming.")
    changed = sorted(k for k in a["images"] if a["images"][k] != b["images"][k])
    if not changed:
        raise ValueError("No changed packed texture on the selected map.")
    if changed != [name]:
        raise ValueError("Working copy changed another packed texture.")
    before, after = dict(a["images"][name]), dict(b["images"][name])
    original_hash, changed_hash = before.pop("data"), after.pop("data")
    if before != after or original_hash == changed_hash:
        raise ValueError("Texture dimensions, color space and alpha mode must remain unchanged.")
    (root / "audit-before.image").write_bytes(original_pixels)
    (root / "audit-after.image").write_bytes(bytes(bpy.data.images[name].packed_file.data))
    if sha(baseline) != cfg["baselineHash"] or sha(working) != cfg["workingHash"] or sha(glb) != cfg["inputHash"]:
        raise ValueError("Audit inputs changed during inspection.")
    return {"baselineHash": cfg["baselineHash"], "workingHash": cfg["workingHash"],
            "sourceSceneSha256": live_sha, "material": cfg["material"], "channel": cfg["channel"],
            "imageName": name, "originalImageHash": original_hash, "changedImageHash": changed_hash,
            "affectedObjects": affected, "size": before["size"], "colorSpace": before["colorSpace"],
            "geometryUvNamesAndBindingsUnchanged": True}


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"])
    try:
        if cfg["mode"] != "audit-texture-edit":
            raise ValueError("Unexpected texture audit request.")
        proof = run(cfg)
        result = {"format": 1, "mode": cfg["mode"], "autoexec": "disabled",
                  "sourceHash": cfg["inputHash"], "blenderVersion": bpy.app.version_string, **proof}
    except Exception as error:
        report.write_text(json.dumps({"error": str(error)}), encoding="utf-8")
        raise
    report.write_text(json.dumps(result, allow_nan=False), encoding="utf-8")
