"""Apply one registered corner snapshot to a new BLEND and independently audit."""
import bpy
import hashlib
import json
from pathlib import Path
import sys

# The Rust runner creates this private directory and writes the bundled files.
# Never import helpers from the input BLEND directory or the workspace.
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.dont_write_bytecode = True
from stage14_surface_capture import capture, digest, topology_digest, MAX_OUTPUT
from scoped_texture_capture import evidence, safe_image
from scoped_texture_policy import packed_environment
from preservation_fingerprint import clear_image_fingerprint_cache
from workbench_audit import graph

REGION = "native-character-uv-surface-capture"
PROFILE = "native-character-uv-surface-restore"
MAX_NORMAL_ERROR = 0.00002
PROTECTED_EXCLUSIONS = {"uv", "normals", "materials", "uvLayers", "activeUvLayer",
                        "materialNames", "materialSlots", "materialData"}
SURFACE_ATTRIBUTES = {"material_index", ".material_index", "custom_normal", ".custom_normal"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def open_surface(path):
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.ops.wm.open_mainfile(filepath=str(path), load_ui=False, use_scripts=False)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    data = bpy.data
    trees = list(data.node_groups)
    trees.extend(owner.node_tree for collection in (data.materials, data.worlds, data.lights)
                 for owner in collection if getattr(owner, "node_tree", None))
    nodes = [node for tree in trees for node in tree.nodes]
    external = (any(getattr(data, collection, ()) for collection in
                    ("cache_files", "volumes", "movieclips", "sounds", "texts"))
                or any(font.filepath != "<builtin>" and not font.packed_file for font in data.fonts)
                or any(node.bl_idname == "ShaderNodeScript"
                       or (node.bl_idname == "ShaderNodeTexIES" and node.mode == "EXTERNAL")
                       or (getattr(node, "image", None) is not None
                           and node.image.type in ("RENDER_RESULT", "COMPOSITING"))
                       for node in nodes))
    packed_environment(data.libraries, external,
                       (safe_image(image) for image in data.images
                        if image.type not in ("RENDER_RESULT", "COMPOSITING")),
                       any(obj.instance_type != "NONE" for obj in data.objects))
    clear_image_fingerprint_cache()
    bpy.context.view_layer.update()
    return list(bpy.context.scene.objects)


def snapshot_read(path, sha):
    require(path.is_file() and 0 < path.stat().st_size <= MAX_OUTPUT and digest(path) == sha,
            "The exact saved snapshot bytes changed.")
    with path.open("rb") as file:
        data = json.load(file)
    require(data.get("format") == 1 and data.get("profile") == REGION and data.get("meshes"),
            "The saved snapshot was not a native Character surface capture.")
    return data["meshes"]


def layer_order(row):
    layers = row["uvLayers"]
    order = row.get("uvLayerOrder")
    if order is None:
        require(len(layers) <= 1, "This older multi-layer snapshot did not record UV order. Capture a fresh snapshot.")
        order = list(layers)
    require(len(order) == len(set(order)) and set(order) == set(layers),
            "The saved UV layer order is invalid.")
    return order


def bind(objects, snapshot):
    active = {o.name:o for o in objects if o.type == "MESH"}
    require(active.keys() == snapshot.keys(), "The saved mesh object set does not match the candidate.")
    for name, obj in active.items():
        row = snapshot[name]
        require(obj.mode == "OBJECT" and obj.data.users == 1,
                "Surface restore requires an ordinary, unshared mesh in Object Mode: " + name)
        require(topology_digest(obj.data) == row["topologyFingerprint"],
                "Exact topology/corner/position mismatch. Surface was not restored: " + name)
        require(all(m["link"] == "DATA" and m["name"] and bpy.data.materials.get(m["name"])
                    for m in row["materialSlots"])
                and all(slot.link == "DATA" and slot.material for slot in obj.material_slots),
                "Missing, empty or object-linked material slot is outside this restore contract: " + name)
        layer_order(row)
    return active


def protection(objects, active):
    data = evidence(objects)
    # Users of a named material can change when face slot assignments are
    # restored. The material/image graphs and all object identities cannot.
    data.pop("users")
    data["allMaterials"] = {m.name: graph(m) for m in bpy.data.materials}
    data["orphanMaterials"] = {m.name for m in bpy.data.materials
                               if m.users == 0 and not m.use_fake_user}
    for name, obj in active.items():
        row = data["objects"][name]
        for field in ("materialSlotLinks", "materials", "dataMaterials"):
            row.pop(field, None)
        for field in PROTECTED_EXCLUSIONS:
            row["mesh"].pop(field, None)
        uv_names = {layer.name for layer in obj.data.uv_layers}
        for field in set(row["attributes"]):
            if (field in SURFACE_ATTRIBUTES or field in uv_names
                    or any(field in {prefix+name for prefix in (".vs.", ".es.", ".pn.")}
                           for name in uv_names)):
                row["attributes"].pop(field)
    return data


def protected_equal(before, after):
    # Blender may discard already-unreferenced, unpinned datablocks during
    # save. A material that had any user is still protected, including one
    # that the candidate's new face slots no longer use.
    prior_orphans = before.pop("orphanMaterials")
    after.pop("orphanMaterials")
    for name in prior_orphans - set(after["allMaterials"]):
        before["allMaterials"].pop(name)
    return after == before


def apply(obj, row):
    mesh = obj.data
    names = layer_order(row)
    for layer in list(mesh.uv_layers):
        mesh.uv_layers.remove(layer)
    for name in names:
        layer = mesh.uv_layers.new(name=name)
        values = row["uvLayers"][name]
        require(len(layer.data) == len(values), "UV corner count changed.")
        layer.data.foreach_set("uv", [float(v) for uv in values for v in uv])
    if row["activeUvLayer"] is not None:
        mesh.uv_layers.active = mesh.uv_layers[row["activeUvLayer"]]
    if row["renderUvLayer"] is not None:
        mesh.uv_layers[row["renderUvLayer"]].active_render = True
    mesh.materials.clear()
    for slot in row["materialSlots"]:
        mesh.materials.append(bpy.data.materials[slot["name"]])
    for face, index in zip(mesh.polygons, row["faceMaterialIndices"], strict=True):
        face.material_index = index
    if row["hasCustomNormals"]:
        mesh.normals_split_custom_set(row["cornerNormals"])
    elif mesh.has_custom_normals:
        with bpy.context.temp_override(object=obj, active_object=obj, selected_objects=[obj]):
            bpy.ops.mesh.customdata_custom_splitnormals_clear()
    mesh.update()


def restored(obj, row):
    actual = capture(obj)
    for key in ("topologyFingerprint", "vertices", "edges", "faces", "corners",
                "uvLayers", "activeUvLayer", "renderUvLayer", "materialSlots",
                "faceMaterialIndices", "hasCustomNormals"):
        require(row[key] == actual[key], "Restored surface did not match saved " + key + ": " + obj.name)
    require(actual["uvLayerOrder"] == layer_order(row), "Restored UV order did not match: " + obj.name)
    require(len(actual["cornerNormals"]) == len(row["cornerNormals"]),
            "Restored normal count changed: " + obj.name)
    error = max(abs(a - b) for c, d in zip(actual["cornerNormals"], row["cornerNormals"])
                for a, b in zip(c, d))
    require(error <= MAX_NORMAL_ERROR, "Restored corner normals did not match: " + obj.name)
    return {"object":obj.name,"corners":actual["corners"],"uvLayers":len(actual["uvLayers"]),
            "materialSlots":len(actual["materialSlots"]),"maxNormalError":error}


def main():
    require(len(sys.argv) - sys.argv.index("--") == 2 and bpy.app.version[:2] == (5, 3),
            "Use the bundled restore worker with Blender 5.3.")
    with Path(sys.argv[-1]).open("rb") as f:
        req = json.load(f)
    keys = {"mode","input","inputHash","snapshot","snapshotHash","output","report"}
    require(set(req) in (keys, keys | {"outputHash"}), "Invalid closed restore request.")
    source, snapshot, output, report = (Path(req[k]).resolve() for k in ("input","snapshot","output","report"))
    require(len({source,snapshot,output,report}) == 4 and digest(source) == req["inputHash"],
            "The approved input and output must be separate, with exact source hash.")
    rows = snapshot_read(snapshot, req["snapshotHash"])
    before_objects = open_surface(source)
    before_meshes = bind(before_objects, rows)
    before = protection(before_objects, before_meshes)
    if req["mode"] == "apply":
        require(not output.exists() and "outputHash" not in req, "A new isolated candidate is required.")
        for name, obj in before_meshes.items():
            apply(obj, rows[name])
        bpy.context.view_layer.update()
        for name, obj in before_meshes.items():
            restored(obj, rows[name])
        bpy.context.preferences.filepaths.save_version = 0
        bpy.ops.wm.save_as_mainfile(filepath=str(output), check_existing=False)
        details = []
    elif req["mode"] == "audit":
        require(digest(output) == req["outputHash"], "The saved candidate BLEND changed before audit.")
        after_objects = open_surface(output)
        after_meshes = bind(after_objects, rows)
        details = [restored(obj, rows[name]) for name, obj in sorted(after_meshes.items())]
        require(protected_equal(before, protection(after_objects, after_meshes)),
                "A protected geometry, rig, texture, animation, or other scene property changed.")
    else:
        raise ValueError("Choose apply or audit.")
    require(digest(source) == req["inputHash"] and digest(snapshot) == req["snapshotHash"],
            "The input BLEND or snapshot changed during the operation.")
    with report.open("x", encoding="utf-8") as file:
        json.dump({"format":1,"profile":PROFILE,"mode":req["mode"],"inputHash":req["inputHash"],
                   "snapshotHash":req["snapshotHash"],"outputHash":digest(output),
                   "protectedStateUnchanged":req["mode"]=="audit",
                   "details":details,"autoexec":"disabled-by-runner"}, file,
                  sort_keys=True, indent=2, allow_nan=False)


if __name__ == "__main__":
    main()
