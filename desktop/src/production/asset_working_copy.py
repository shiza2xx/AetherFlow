"""Convert and independently reopen a closed, exact, static asset in Blender."""
import array
import hashlib
import json
import struct
import sys
from pathlib import Path

import bpy


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def blob_sha(data):
    return hashlib.sha256(data).hexdigest()


def seq_hash(collection, attr, dtype, components=1):
    values = array.array(dtype, [0]) * (len(collection) * components)
    collection.foreach_get(attr, values)
    return blob_sha(values)


def canonical_hash(value):
    return blob_sha(json.dumps(value, sort_keys=True, allow_nan=False, separators=(",", ":")).encode())


def image_details(image):
    if image.library or image.source != "FILE" or len(image.packed_files) != 1:
        raise ValueError(f"{image.name}: expected one local packed PNG/JPEG image.")
    return {"size": list(image.size), "data": blob_sha(image.packed_file.data),
            "colorSpace": image.colorspace_settings.name, "alphaMode": image.alpha_mode}


def socket_value(socket):
    if not hasattr(socket, "default_value"):
        return None
    v = socket.default_value
    if isinstance(v, (int, float, str, bool)) or v is None:
        return v
    try:
        return list(v)
    except TypeError:
        raise ValueError(f"Unsupported socket value: {socket.name}.")


def tree_state(tree):
    node_keys = ("interpolation", "extension", "projection", "uv_map", "space", "vector_type",
                 "operation", "data_type", "blend_type", "clamp_factor", "clamp_result", "attribute_name")
    nodes = {}
    for node in tree.nodes:
        values = {k: getattr(node, k) for k in node_keys if hasattr(node, k)}
        values["type"] = node.bl_idname
        values["inputs"] = [(s.identifier, socket_value(s)) for s in node.inputs]
        if node.type == "TEX_IMAGE":
            if node.image is None:
                raise ValueError("A texture node has no image.")
            values["image"] = node.image.name
        if node.type == "GROUP":
            values["group"] = node.node_tree.name if node.node_tree else None
        nodes[node.name] = values
    return {"nodes": nodes, "links": sorted(
        (link.from_node.name, link.from_socket.identifier, link.to_node.name, link.to_socket.identifier)
        for link in tree.links if link.is_valid)}


def snapshot():
    scene = bpy.context.scene
    if (bpy.data.actions or bpy.data.shape_keys or bpy.data.libraries or bpy.data.texts
            or any(o.type not in ("MESH", "EMPTY") for o in scene.objects)):
        raise ValueError("Working copies support only closed static mesh assets.")
    objects, meshes, materials, nodes, images = {}, {}, {}, {}, {}
    triangles = 0
    bpy.context.view_layer.update()
    for obj in scene.objects:
        objects[obj.name] = {"type": obj.type, "parent": obj.parent.name if obj.parent else None,
                             "parentType": obj.parent_type, "matrix": [list(r) for r in obj.matrix_world],
                             "data": obj.data.name if obj.data else None,
                             "materials": [s.material.name if s.material else None for s in obj.material_slots]}
        if obj.type != "MESH":
            continue
        if obj.modifiers or obj.constraints or obj.animation_data:
            raise ValueError("Unsupported mutable source object state.")
        mesh = obj.data
        mesh.calc_loop_triangles()
        triangles += len(mesh.loop_triangles)
        if mesh.name in meshes:
            continue
        uv = {layer.name: {"uv": seq_hash(layer.uv, "vector", "f", 2),
                           "render": layer.active_render}
              for layer in mesh.uv_layers}
        color = {}
        for attr in mesh.color_attributes:
            color[attr.name] = (attr.domain, attr.data_type, seq_hash(attr.data, "color", "f", 4))
        meshes[mesh.name] = {
            "vertices": len(mesh.vertices), "edges": len(mesh.edges), "faces": len(mesh.polygons),
            "positions": seq_hash(mesh.vertices, "co", "f", 3),
            "edgeIndices": seq_hash(mesh.edges, "vertices", "i", 2),
            "cornerIndices": seq_hash(mesh.loops, "vertex_index", "i"),
            "cornerNormals": seq_hash(mesh.corner_normals, "vector", "f", 3),
            "cornerCounts": seq_hash(mesh.polygons, "loop_total", "i"),
            "faceMaterials": seq_hash(mesh.polygons, "material_index", "i"),
            "smoothFlags": seq_hash(mesh.polygons, "use_smooth", "b"),
            "uv": uv, "uvOrder": [layer.name for layer in mesh.uv_layers], "colors": color,
        }
    for mat in bpy.data.materials:
        if mat.library or mat.node_tree is None:
            raise ValueError(f"Unsupported material: {mat.name}.")
        materials[mat.name] = {"backface": mat.use_backface_culling,
                               "renderMethod": mat.surface_render_method,
                               "graph": tree_state(mat.node_tree)}
    for tree in bpy.data.node_groups:
        if tree.bl_idname != "ShaderNodeTree" or tree.library:
            raise ValueError("Unexpected external or non-shader node group.")
        nodes[tree.name] = tree_state(tree)
    for img in bpy.data.images:
        if img.name == "Render Result" and img.source == "VIEWER":
            continue
        images[img.name] = image_details(img)
    if not meshes or triangles == 0:
        raise ValueError("No editable mesh triangles in this asset.")
    details = {"objects": objects, "meshes": meshes, "materials": materials,
               "groups": nodes, "images": images, "triangles": triangles}
    return details


def original_contract(path, data):
    raw = path.read_bytes()
    size, kind = struct.unpack_from("<I4s", raw, 12)
    if kind != b"JSON":
        raise ValueError("Expected GLB JSON chunk.")
    doc = json.loads(raw[20:20+size])
    bsize, kind = struct.unpack_from("<I4s", raw, 20+size)
    if kind != b"BIN\0":
        raise ValueError("Expected closed GLB binary chunk.")
    binary = memoryview(raw)[28+size:28+size+bsize]
    raw_images = []
    for image in doc.get("images", []):
        view = doc["bufferViews"][image["bufferView"]]
        start = view.get("byteOffset", 0)
        raw_images.append(blob_sha(binary[start:start + view["byteLength"]]))
    # Verify original names when authored. Unnamed nodes/materials use
    # Blender's deterministic import names in the independent round-trip.
    roots = doc.get("scenes", [])[doc.get("scene", 0)].get("nodes", [])
    all_nodes = doc.get("nodes", [])
    nodes = set()
    def visit(i):
        if i not in nodes:
            nodes.add(i)
            for child in all_nodes[i].get("children", []):
                visit(child)
    for i in roots:
        visit(i)
    mesh_nodes = [all_nodes[i] for i in nodes if "mesh" in all_nodes[i]]
    names = [entry["name"] for entry in mesh_nodes if entry.get("name")]
    if len(set(names)) != len(names) or any(
        name not in data["objects"] or data["objects"][name]["type"] != "MESH" for name in names
    ):
        raise ValueError("Blender import would rename or lose an authored mesh-object name.")
    used = set()
    for entry in mesh_nodes:
        for prim in doc["meshes"][entry["mesh"]]["primitives"]:
            if "material" in prim:
                used.add(prim["material"])
    verified = {}
    for index in sorted(used):
        original = doc["materials"][index]
        pbr = original.get("pbrMetallicRoughness", {})
        named = original.get("name")
        expected = {}
        for channel, binding in (("baseColor", pbr.get("baseColorTexture")),
                                 ("metallicRoughness", pbr.get("metallicRoughnessTexture")),
                                 ("normal", original.get("normalTexture")),
                                 ("occlusion", original.get("occlusionTexture")),
                                 ("emissive", original.get("emissiveTexture"))):
            if binding:
                expected[channel] = (raw_images[doc["textures"][binding["index"]]["source"]],
                                     binding.get("texCoord", 0))
        if not named and expected:
            raise ValueError("A textured material needs a unique authored name for exact verification.")
        if not named:
            continue
        if named in verified or named not in data["materials"]:
            raise ValueError("Blender import would rename or lose an authored material.")
        mat = bpy.data.materials[named]
        inputs = [n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED"]
        if len(inputs) != 1:
            raise ValueError(f"{named}: cannot audit the original Principled material.")
        meshes = {o.data for o in bpy.context.scene.objects if o.type == "MESH"
                  and any(s.material == mat for s in o.material_slots)}
        def image_binding(node):
            links = node.inputs["Vector"].links
            if links and (len(links) != 1 or links[0].from_node.type != "UVMAP"):
                raise ValueError(f"{named}: an imported texture uses an unsupported vector mapping.")
            uv = links[0].from_node.uv_map if links else None
            indexes = set()
            for mesh in meshes:
                indices = [i for i, layer in enumerate(mesh.uv_layers)
                           if layer.name == uv] if uv else [
                               i for i, layer in enumerate(mesh.uv_layers) if layer.active_render]
                if len(indices) != 1:
                    raise ValueError(f"{named}: an imported texture lost a source UV set.")
                indexes.add(indices[0])
            if len(indexes) != 1:
                raise ValueError(f"{named}: material uses inconsistent imported UV sets.")
            return (data["images"][node.image.name]["data"], indexes.pop())
        actual = {image_binding(n) for n in mat.node_tree.nodes if n.type == "TEX_IMAGE" and n.image}
        if set(expected.values()) != actual:
            raise ValueError(f"{named}: Blender changed or omitted a source image or UV binding.")
        # Verify the exposed Workbench channels are upstream of their expected socket.
        def upstream(socket, visited):
            found = set()
            for link in socket.links:
                n = link.from_node
                if n.name in visited:
                    continue
                visited.add(n.name)
                if n.type == "TEX_IMAGE":
                    found.add(image_binding(n))
                else:
                    for inp in n.inputs:
                        found |= upstream(inp, visited)
            return found
        for label, socket in (("baseColor", "Base Color"), ("normal", "Normal")):
            if label in expected and upstream(inputs[0].inputs[socket], set()) != {expected[label]}:
                raise ValueError(f"{named}: wrong linked {label} image or UV set.")
        verified[named] = {channel: {"sha256": sha, "texCoord": uv}
                           for channel, (sha, uv) in expected.items()}
    return verified


def open_glb(source):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.preferences.filepaths.use_scripts_auto_execute = False
    if "FINISHED" not in bpy.ops.import_scene.gltf(filepath=str(source), merge_vertices=False):
        raise ValueError("Blender could not import the exact approved GLB.")
    # The glTF importer packs embedded textures itself. Do not blanket-pack
    # arbitrary referenced files; snapshot explicitly rejects any external.


def run(cfg):
    root = Path.cwd().resolve()
    src, dst = Path(cfg["input"]), Path(cfg["output"])
    if src != root / "approved.glb" or dst != root / "outputs" / "baseline.blend":
        raise ValueError("Expected fixed private working-copy paths.")
    if sha(src) != cfg["inputHash"]:
        raise ValueError("Approved asset bytes changed.")
    open_glb(src)
    source = snapshot()
    if source["triangles"] != cfg["triangles"]:
        raise ValueError("Blender GLB import changed the source triangle count.")
    bound = original_contract(src, source)
    source_sha = canonical_hash(source)
    if cfg["mode"] == "generate-asset-blend":
        bpy.context.preferences.filepaths.save_version = 0
        if "FINISHED" not in bpy.ops.wm.save_as_mainfile(filepath=str(dst), compress=False):
            raise ValueError("Blender did not save an editable working baseline.")
        return {"sourceSceneSha256": source_sha, "outputHash": sha(dst)}
    if cfg["mode"] != "verify-asset-blend" or sha(dst) != cfg["outputHash"] or source_sha != cfg["sourceSceneSha256"]:
        raise ValueError("The exact generated baseline or source snapshot changed.")
    if "FINISHED" not in bpy.ops.wm.open_mainfile(filepath=str(dst), load_ui=False, use_scripts=False):
        raise ValueError("Blender could not independently reopen the working baseline.")
    reopened = snapshot()
    differing = [k for k in source if source[k] != reopened[k]]
    if differing:
        raise ValueError(f"Reopened working copy changed preserved data: {differing}.")
    if sha(src) != cfg["inputHash"] or sha(dst) != cfg["outputHash"]:
        raise ValueError("Source or baseline was modified during verification.")
    return {"sourceSceneSha256": source_sha, "outputHash": cfg["outputHash"],
            "triangles": reopened["triangles"], "meshNames": sorted(reopened["meshes"]),
            "objectNames": sorted(reopened["objects"]), "packedImages": reopened["images"],
            "originalMaterialMaps": bound, "geometryUvNormalsMaterialNamesVerified": True,
            "blenderReopened": True}


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"])
    try:
        proof = run(cfg)
        result = {"format": 1, "mode": cfg["mode"], "autoexec": "disabled",
                  "sourceHash": cfg["inputHash"], "blenderVersion": bpy.app.version_string, **proof}
    except Exception as error:
        report.write_text(json.dumps({"error": str(error)}), encoding="utf-8")
        raise
    report.write_text(json.dumps(result, allow_nan=False), encoding="utf-8")
