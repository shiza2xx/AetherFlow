"""Export a separate GLB preview from an exact, packed, static managed BLEND."""
import hashlib
import json
from pathlib import Path
import sys

import bpy
from mathutils import Vector


def sha(path):
    with open(path, "rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
source, output, report = (Path(cfg[k]).resolve() for k in ("input", "output", "report"))
if len({source, output, report}) != 3 or output.exists() or report.exists() or sha(source) != cfg["hash"]:
    raise ValueError("Preview input or output did not match its managed job.")
bpy.context.preferences.filepaths.use_scripts_auto_execute = False
bpy.ops.wm.open_mainfile(filepath=str(source), load_ui=False)
bpy.context.preferences.filepaths.use_scripts_auto_execute = False
bpy.context.view_layer.update()
objects = [o for o in bpy.context.scene.objects if o.type == "MESH"]
wanted = {"Atelier_" + g["key"] for g in cfg["groups"]}
if {o.name for o in objects} != wanted or {o.get("atelier_group") for o in objects} != {g["key"] for g in cfg["groups"]}:
    raise ValueError("Saved assembly does not contain its exact texture-group manifest.")
if any(o.parent or o.animation_data or o.modifiers or o.constraints for o in objects):
    raise ValueError("Use a static pre-rig assembly for this preview.")
head = next(o for o in objects if o.name == "Atelier_head")
corners = [head.matrix_world @ Vector(corner) for corner in head.bound_box]
pivot = [(min(p[i] for p in corners) + max(p[i] for p in corners)) / 2 for i in range(3)]
for obj in objects:
    obj.data.calc_loop_triangles()
triangles = sum(len(o.data.loop_triangles) for o in objects)
bpy.ops.object.select_all(action="DESELECT")
for obj in objects:
    obj.hide_set(False)
    obj.select_set(True)
result = bpy.ops.export_scene.gltf(
    filepath=str(output), export_format="GLB", use_selection=True,
    export_animations=False, export_skins=False, export_morph=False,
)
if "FINISHED" not in result or not output.is_file() or sha(source) != cfg["hash"]:
    raise ValueError("Could not export a preview of the verified saved assembly.")
with report.open("x", encoding="utf-8") as handle:
    json.dump({"autoexec": "disabled", "inputHash": cfg["hash"], "outputHash": sha(output),
               "blenderVersion": bpy.app.version_string, "triangles": triangles, "groupCount": len(objects),
               "headFitPivotBlender": pivot}, handle, allow_nan=False)
