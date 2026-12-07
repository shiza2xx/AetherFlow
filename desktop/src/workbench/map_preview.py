"""Reopen a single direct, content-addressed packed image without evaluating a scene."""
import hashlib
import json
import sys
from pathlib import Path

import bpy

sys.path.insert(0, str(Path(__file__).resolve().parent))
from material_maps import MAX_MAP_BYTES, channel_node, direct_vector, surface_shader
from preflight import inspect_closed
from preview import digest, label


def extract(root, source_hash):
    raw = root / "source.blend"
    claim = json.loads((root / "map.json").read_text(encoding="utf-8"))
    if tuple(bpy.app.version[:2]) != (5, 3) or bpy.app.autoexec_fail:
        raise ValueError("This packed map preview requires Blender 5.3.")
    if claim["sourceSha256"] != source_hash or digest(raw) != source_hash:
        raise ValueError("The inspected BLEND changed. Reinspect the source.")
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    decoded = root / "inspection.blend"
    inspect_closed(raw, decoded)
    if "FINISHED" not in bpy.ops.wm.open_mainfile(filepath=str(decoded), load_ui=False, use_scripts=False):
        raise ValueError("Blender refused the checked inspection file.")
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    if bpy.data.libraries or bpy.data.cache_files or bpy.data.movieclips or bpy.data.sounds or bpy.data.volumes:
        raise ValueError("The opened scene references external data.")
    if any(im.source not in ("FILE", "GENERATED", "VIEWER")
           or (im.source == "FILE" and not im.packed_file) for im in bpy.data.images):
        raise ValueError("The opened scene contains an unpacked image.")
    # Compare against labels exactly as shown in the inspection, but reject
    # collisions instead of silently picking a different material or node.
    matches = [m for m in bpy.data.materials if label(m.name) == claim["material"]]
    if len(matches) != 1:
        raise ValueError("The inspected material label is missing or ambiguous.")
    material = matches[0]
    shader = surface_shader(material)
    if not shader or shader.mute:
        raise ValueError("No direct Principled Surface for this material.")
    node, _, issue = channel_node(shader, claim["channel"])
    if issue or label(node.name) != claim["node"] or not node.image:
        raise ValueError("The selected channel does not match the inspected image node.")
    if sum(label(n.name) == claim["node"] for n in material.node_tree.nodes) != 1:
        raise ValueError("The inspected node label is ambiguous.")
    if direct_vector(node)[1]:
        raise ValueError("The selected image does not have a supported direct UV link.")
    image = node.image
    packed = tuple(image.packed_files)
    if (image.source != "FILE" or len(packed) != 1 or not packed[0].packed_file
            or label(image.name) != claim["image"]
            or label(image.colorspace_settings.name) != claim["colorSpace"]):
        raise ValueError("The exact single packed image could not be verified.")
    file = packed[0].packed_file
    if not 0 < file.size <= MAX_MAP_BYTES:
        raise ValueError("Packed image exceeds the preview byte limit.")
    data = file.data
    if len(data) != file.size or hashlib.sha256(data).hexdigest() != claim["payloadSha256"]:
        raise ValueError("Packed image bytes do not match the inspected SHA-256.")
    with (root / "map.bytes").open("xb") as out:
        out.write(data)
    return claim


if __name__ == "__main__":
    root = Path.cwd()
    try:
        result = extract(root, sys.argv[-1])
    except Exception as e:
        with (root / "report.json").open("x", encoding="utf-8") as f:
            json.dump({"error": label(e) or "The packed map could not be verified."}, f)
        raise
    with (root / "report.json").open("x", encoding="utf-8") as f:
        json.dump(result, f, allow_nan=False)
