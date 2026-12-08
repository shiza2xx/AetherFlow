"""Blender adapter for exact Workbench texture scope; no filesystem image reads."""
import bpy

from preservation_fingerprint import clear_image_fingerprint_cache
from scoped_texture_policy import packed_environment
from workbench_audit import capture_loaded, graph


def safe_image(image):
    return {"name": image.name, "type": image.type, "source": image.source,
            "users": image.users, "packed": bool(image.packed_file),
            "packedCount": len(image.packed_files)}


def open_packed(path):
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    bpy.ops.wm.open_mainfile(filepath=str(path), load_ui=False)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    data = bpy.data
    trees = list(data.node_groups)
    trees.extend(owner.node_tree for collection in
                 (data.materials, data.worlds, data.lights)
                 for owner in collection if getattr(owner, "node_tree", None))
    external = (any(getattr(data, collection, ()) for collection in
                    ("cache_files", "volumes", "movieclips", "sounds", "texts"))
                or any(v.filepath != "<builtin>" and not v.packed_file for v in data.fonts)
                or any(node.bl_idname == "ShaderNodeScript" or
                       (node.bl_idname == "ShaderNodeTexIES" and node.mode == "EXTERNAL")
                       for tree in trees for node in tree.nodes))
    packed_environment(data.libraries, external, map(safe_image, data.images),
                       any(obj.instance_type != "NONE" for obj in data.objects))
    clear_image_fingerprint_cache()
    bpy.context.view_layer.update()
    return list(bpy.context.scene.objects)


def id_key(datablock):
    return datablock.bl_rna.identifier, datablock.name


def evidence(active):
    data = bpy.data
    rows = capture_loaded(data.objects)
    rows["activeMeshes"] = {o.name for o in active if o.type == "MESH"}
    rows["activeScene"] = bpy.context.scene.name
    rows["sceneMembership"] = {scene.name: sorted(obj.name for obj in scene.objects)
                               for scene in data.scenes}
    rows["users"] = {id_key(block): {id_key(user) for user in users}
                     for block, users in data.user_map().items()}
    rows["imageBindings"] = {}
    # Include inactive and disconnected image nodes, material overrides and
    # nested groups. An in-place image payload change may affect those too.
    trees = [(m.name, m.node_tree) for m in data.materials if m.use_nodes and m.node_tree]
    trees.extend(((None, tree) for tree in data.node_groups))
    trees.extend((None, owner.node_tree) for collection in (data.worlds, data.lights)
                 for owner in collection if getattr(owner, "node_tree", None))
    for material, tree in trees:
        for index, node in enumerate(tree.nodes):
            image = getattr(node, "image", None)
            if image is not None:
                rows["imageBindings"].setdefault(image.name, set()).add((material, index))
    for obj in data.objects:
        if obj.type == "MESH":
            row = rows["objects"][obj.name]
            row["materialSlotLinks"] = [slot.link for slot in obj.material_slots]
            # The legacy fingerprint includes datablock slots; use effective
            # slots as well so object-linked overrides are also protected.
            row["dataMaterials"] = row.pop("materials")
            row["materials"] = [graph(slot.material) if slot.material else None for slot in obj.material_slots]
    for image in data.images:
        if image.name in rows["images"]:
            rows["images"][image.name].update(
                size=list(image.size), channels=image.channels, alphaMode=image.alpha_mode,
                source=image.source, packedCount=len(image.packed_files))
    return rows
