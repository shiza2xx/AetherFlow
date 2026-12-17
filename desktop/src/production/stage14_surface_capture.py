"""Read-only capture of exact UVs, per-corner normals and material bindings."""
import bpy
import importlib.util
import json
from pathlib import Path
import sys
import math

# Only the trusted sibling bundled by the application; never look through
# Python sys.path or the input BLEND directory.
sys.dont_write_bytecode = True
mask_spec = importlib.util.spec_from_file_location(
    "native_uv_mask_helpers", Path(__file__).with_name("stage14_uv_mask.py")
)
mask = importlib.util.module_from_spec(mask_spec)
mask_spec.loader.exec_module(mask)
digest, exact_label, topology_digest = mask.digest, mask.exact_label, mask.topology_digest

MAX_OBJECTS = 96
MAX_LOOPS = 360_000
MAX_UV_LAYERS = 8
MAX_UV_POINTS = 1_200_000
MAX_MATERIALS = 512
MAX_OUTPUT = 64 * 1024 * 1024


class BoundedText:
    def __init__(self, path):
        self.target = path.open("x", encoding="utf-8")
        self.count = 0

    def write(self, text):
        self.count += len(text.encode("utf-8"))
        if self.count > MAX_OUTPUT:
            raise ValueError("Surface snapshot exceeds the supported size.")
        return self.target.write(text)

    def close(self):
        self.target.close()


def validate_mesh(mesh, obj):
    if not exact_label(obj.name, 160):
        raise ValueError("Mesh names must be nonempty and bounded.")
    if not len(mesh.loops) or len(mesh.corner_normals) != len(mesh.loops):
        raise ValueError("Surface capture requires an exact corner normal per indexed loop.")
    if len(mesh.uv_layers) > MAX_UV_LAYERS or len(obj.material_slots) > MAX_MATERIALS:
        raise ValueError("The mesh exceeds the supported UV-layer or material-slot limit.")
    for layer in mesh.uv_layers:
        if not exact_label(layer.name, 120) or len(layer.data) != len(mesh.loops):
            raise ValueError("A UV layer name or corner mapping is not supported.")
    if any(slot.material is not None and not exact_label(slot.material.name, 160)
           for slot in obj.material_slots):
        raise ValueError("Material names must be nonempty and bounded.")
    if any(not 0 <= poly.material_index < max(1, len(obj.material_slots)) for poly in mesh.polygons):
        raise ValueError("A polygon points outside its recorded material slots.")
    if any(not all(math.isfinite(x) for x in v.co) for v in mesh.vertices):
        raise ValueError("The mesh contains a nonfinite position.")


def capture(obj):
    mesh = obj.data
    validate_mesh(mesh, obj)
    return {
        "topologyFingerprint": topology_digest(mesh),
        "vertices": len(mesh.vertices),
        "edges": len(mesh.edges),
        "faces": len(mesh.polygons),
        "corners": len(mesh.loops),
        "uvLayers": {layer.name: [[float(v.uv.x), float(v.uv.y)] for v in layer.data]
                     for layer in mesh.uv_layers},
        "uvLayerOrder": [layer.name for layer in mesh.uv_layers],
        "activeUvLayer": mesh.uv_layers.active.name if mesh.uv_layers.active is not None else None,
        "renderUvLayer": next((layer.name for layer in mesh.uv_layers if layer.active_render), None),
        "materialSlots": [{"name": slot.material.name if slot.material else None, "link": slot.link}
                          for slot in obj.material_slots],
        "faceMaterialIndices": [int(poly.material_index) for poly in mesh.polygons],
        "cornerNormals": [[float(v.vector.x), float(v.vector.y), float(v.vector.z)] for v in mesh.corner_normals],
        "hasCustomNormals": bool(mesh.has_custom_normals),
    }


def main():
    if len(sys.argv) - sys.argv.index("--") != 2 or bpy.app.version[:2] != (5, 3):
        raise ValueError("Use the bundled capture worker with Blender 5.3.")
    with Path(sys.argv[-1]).open("rb") as file:
        request = json.load(file)
    if set(request) != {"source", "inputHash", "output", "report"}:
        raise ValueError("Invalid closed surface capture request.")
    source, output, report = (Path(request[key]) for key in ("source", "output", "report"))
    source_hash = request["inputHash"]
    if len({source.resolve(), output.resolve(), report.resolve()}) != 3:
        raise ValueError("Surface capture output must be separate from the input BLEND.")
    if digest(source) != source_hash:
        raise ValueError("Input BLEND did not match the saved hash.")
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.ops.wm.open_mainfile(filepath=str(source), load_ui=False, use_scripts=False)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    objects = sorted((o for o in bpy.context.scene.objects if o.type == "MESH"), key=lambda o: o.name)
    nloops = sum(len(o.data.loops) for o in objects)
    npoints = sum(len(o.data.loops) * len(o.data.uv_layers) for o in objects)
    if (not objects or len(objects) > MAX_OBJECTS or nloops > MAX_LOOPS or npoints > MAX_UV_POINTS
            or sum(len(o.data.vertices) for o in objects) > MAX_LOOPS
            or sum(len(o.data.edges) for o in objects) > 2 * MAX_LOOPS):
        raise ValueError("This surface exceeds the supported mesh or corner counts.")
    data = {"format": 1, "profile": "native-character-uv-surface-capture", "sourceHash": source_hash,
            "meshes": {o.name: capture(o) for o in objects}}
    if digest(source) != source_hash:
        raise ValueError("Input BLEND changed during surface capture.")
    writer = BoundedText(output)
    try:
        json.dump(data, writer, sort_keys=True, separators=(",", ":"), allow_nan=False)
    finally:
        writer.close()
    with report.open("x", encoding="utf-8") as file:
        json.dump({"format": 1, "profile": data["profile"], "inputHash": source_hash,
                   "outputHash": digest(output), "objects": len(objects), "corners": nloops,
                   "uvPoints": npoints, "autoexec": "disabled-by-runner"}, file,
                  sort_keys=True, indent=2)


if __name__ == "__main__":
    main()
