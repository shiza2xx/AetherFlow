"""Report direct packed map bindings on already-checked visible Blender meshes."""
from array import array
import hashlib

from texture_graph import color_image, surface_shader, tangent_map

MAX_MATERIALS = 64
MAX_MESHES = 6
MAX_MAP_BYTES = 64 * 1024 * 1024
MAX_TOTAL_BYTES = 256 * 1024 * 1024


def used_uvs(evaluated, label):
    result = {}
    for name, mesh in evaluated:
        ids = array("i", [0]) * len(mesh.polygons)
        mesh.polygons.foreach_get("material_index", ids)
        layers = tuple(uv.name for uv in mesh.uv_layers)
        render = [uv.name for uv in mesh.uv_layers if uv.active_render]
        row = (label(name), set(layers), render[0] if len(render) == 1 else None)
        materials = {mesh.materials[i] for i in set(ids) if 0 <= i < len(mesh.materials)}
        for mat in materials - {None}:
            result.setdefault(mat, []).append(row)
    return result


def direct_vector(node):
    if node.projection != "FLAT":
        return None, "Non-flat image projection"
    slot = node.inputs.get("Vector")
    if not slot or not slot.is_linked:
        return "", None  # Active Render UV for an implicit Image Texture vector.
    if len(slot.links) == 1:
        link = slot.links[0]
        parent = link.from_node
        if not parent.mute and link.is_valid and not link.is_muted:
            if parent.type == "UVMAP" and link.from_socket.name == "UV":
                if parent.from_instancer:
                    return None, "UV comes from the instancer"
                return parent.uv_map, None
            if parent.type == "TEX_COORD" and link.from_socket.name == "UV":
                if parent.from_instancer:
                    return None, "UV comes from the instancer"
                return "", None
    return None, "Unsupported vector graph (not a direct UV)"


def ready_link(slot):
    if not slot or len(slot.links) != 1:
        return None
    link = slot.links[0]
    return link if link.is_valid and not link.is_muted and not link.from_node.mute else None


def channel_node(shader, role):
    """Resolve the same direct, active channel for evidence and pixel preview."""
    name = {"base-color": "Base Color", "normal": "Normal"}[role]
    slot = shader.inputs.get(name)
    if not slot or not slot.is_linked:
        return None, None, "No linked map"
    link = ready_link(slot)
    normal = tangent_map(link) if role == "normal" and link else None
    if role == "normal":
        link = ready_link(normal.inputs.get("Color")) if normal else None
        if not link:
            return None, None, "Normal input is not a direct Tangent Normal Map"
    node = color_image(link) if link else None
    return (node, normal, None) if node else (None, None, "Not a direct Image Texture Color link")


def material_channels(material, users, get_image, label):
    shader = surface_shader(material)
    if not shader or shader.mute:
        return [], "No unambiguous active Principled Surface"
    channels = []
    for role in ("base-color", "normal"):
        row = {"channel": role}
        channels.append(row)
        node, normal, issue = channel_node(shader, role)
        if issue:
            row.update(status="none" if issue == "No linked map" else "unsupported", note=issue)
            continue
        row["node"] = label(node.name)
        if not node.image:
            row.update(status="unsupported", note="The image node has no image assigned")
            continue
        row["image"] = label(node.image.name)
        evidence, reason = get_image(node.image)
        if not evidence:
            row.update(status="unsupported", note=reason)
            continue
        row.update(evidence)
        sample, reason = direct_vector(node)
        if reason:
            row.update(status="unsupported", note=reason)
            continue
        uv = []
        unresolved = mismatch = False
        for mesh, layers, render in users:
            input_uv = sample or render
            tangent_uv = (normal.uv_map or render) if normal else None
            input_uv = input_uv if input_uv in layers else None
            tangent_uv = tangent_uv if tangent_uv in layers else None
            unresolved |= input_uv is None or bool(normal and tangent_uv is None)
            mismatch |= bool(normal and input_uv and tangent_uv and input_uv != tangent_uv)
            if len(uv) < MAX_MESHES:
                uv.append({"mesh": mesh, "sampling": label(input_uv) if input_uv else None,
                           "tangent": label(tangent_uv) if tangent_uv else None})
        row.update(meshCount=len(users), uv=uv)
        if unresolved:
            row.update(status="ambiguous", note="A used mesh has no matching UV layer or no unique Active Render UV")
        elif mismatch:
            row.update(status="mismatch", note="Sampling UV differs from tangent UV")
        elif normal and row["colorSpace"] != "Non-Color":
            row.update(status="mismatch", note="Tangent normal image is not Non-Color")
        else:
            row.update(status="verified", note="Direct packed map; UV resolved per mesh")
    return channels, None


def inspect_maps(materials, evaluated, label):
    users = used_uvs(evaluated, label)
    cache = {}
    remaining = MAX_TOTAL_BYTES

    def get_image(image):
        nonlocal remaining
        key = image.as_pointer()
        if key in cache:
            return cache[key]
        packed = tuple(image.packed_files)
        if image.source != "FILE" or len(packed) != 1 or not packed[0].packed_file:
            return None, "Only a single packed file image is supported"
        blob = packed[0].packed_file
        size = blob.size
        width, height = image.size
        if not 0 < size <= min(MAX_MAP_BYTES, remaining):
            return None, "Packed-byte inspection budget exceeded"
        if not (1 <= width <= 8192 and 1 <= height <= 8192):
            return None, "Invalid or unsupported image dimensions"
        data = blob.data
        if len(data) != size:
            return None, "Packed image size did not match its stored bytes"
        evidence = {"width": width, "height": height,
                    "colorSpace": label(image.colorspace_settings.name),
                    "payloadSha256": hashlib.sha256(data).hexdigest()}
        remaining -= size
        cache[key] = (evidence, None)
        return cache[key]

    result = {}
    counted = 0
    for material in materials:
        used = users.get(material)
        if not used:
            result[material] = ([], "Material not used on visible preview faces")
        elif counted >= MAX_MATERIALS:
            result[material] = ([], "Visible material inspection limit reached")
        else:
            counted += 1
            result[material] = material_channels(material, used, get_image, label)
    return result
