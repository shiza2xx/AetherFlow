"""Read-only binary FBX import. Paths inside the FBX are never passed to a filesystem API."""
import hashlib
import mmap
import struct
import zlib

import bpy
from io_scene_fbx import import_fbx, parse_fbx

MAGIC = b"Kaydara FBX Binary  \x00\x1a\x00"
MAX_DATA = 256 << 20
MAX_IMAGE_BYTES = 48 << 20
MAX_PIXELS = 32_000_000
STRIDES = {ord(c): w for c, w in zip("bcilfd", (1, 1, 4, 8, 4, 8))}
SCALARS = {ord(c): w for c, w in zip("ZYBCIFDL", (1, 2, 1, 1, 4, 4, 8, 8))}


def envelope(path):
    """Check record, count, nesting and allocation bounds before Blender's parser."""
    with path.open("rb") as source, mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as data:
        if len(data) < 40 or data[:23] != MAGIC:
            raise ValueError("Choose a binary FBX; ASCII FBX is not supported.")
        version, = struct.unpack_from("<I", data, 23)
        if not 7100 <= version <= 7700:
            raise ValueError("Supported binary FBX versions are 7100–7700.")
        wide = version >= 7500
        record = struct.Struct("<QQQB" if wide else "<IIIB")
        nil = bytes(record.size)
        pos, count, total, properties = 27, 0, 0, 0
        limit = len(data)
        parents = []
        while pos + record.size <= limit:
            end, n, size, name = record.unpack_from(data, pos)
            if not end:
                if n or size or name:
                    break
                if not parents and count:
                    return version, count
                break
            start = pos + record.size + name
            stop = start + size
            count += 1
            properties += n
            if (not name or end > limit or stop > end or count > 200_000
                    or n > size or properties > 2_000_000 or len(parents) >= 48):
                break
            p = start
            for _ in range(n):
                if p >= stop:
                    raise ValueError("Truncated FBX property block.")
                tag = data[p]
                p += 1
                if tag in SCALARS:
                    p += SCALARS[tag]
                elif tag in STRIDES and p + 12 <= stop:
                    length, encoding, stored = struct.unpack_from("<III", data, p)
                    expanded = length * STRIDES[tag]
                    total += expanded
                    if encoding not in (0, 1) or (not encoding and stored != expanded):
                        raise ValueError("Unsupported FBX array encoding.")
                    p += 12 + stored
                elif tag in (ord("R"), ord("S")) and p + 4 <= stop:
                    stored, = struct.unpack_from("<I", data, p)
                    if stored > MAX_IMAGE_BYTES or (tag == ord("S") and stored > (1 << 20)):
                        raise ValueError("FBX string or data field exceeds its size limit.")
                    total += stored
                    p += 4 + stored
                else:
                    raise ValueError("Unsupported or incomplete FBX property.")
                if total > MAX_DATA or p > stop:
                    raise ValueError("FBX properties exceed the preview size limit.")
            if p != stop:
                break
            if stop < end:
                if stop > end - record.size or data[end - record.size:end] != nil:
                    break
                parents.append((limit, end))
                limit, pos = end - record.size, stop
            else:
                pos = end
            while parents and pos == limit:
                limit, pos = parents.pop()
        raise ValueError("Malformed FBX node boundaries or FBX scene exceeds its limits.")


def inflate(rows, index, info):
    data, length, kind, stride, swap = info
    size = length * stride
    decoder = zlib.decompressobj()
    raw = decoder.decompress(data, size + 1)
    if len(raw) != size or not decoder.eof or decoder.unused_data or decoder.unconsumed_tail:
        raise ValueError("FBX array does not match its declared size.")
    rows[index] = parse_fbx._create_array(raw, length, kind, stride, swap)


def first(node, key):
    return next((e for e in node.elems if e.id == key), None)


def dims(data):
    if data.startswith(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR") and len(data) >= 33:
        return "png", *struct.unpack_from(">II", data, 16)
    if data.startswith(b"\xff\xd8"):
        pos = 2
        while pos + 4 <= len(data) and data[pos] == 255:
            kind = data[pos + 1]
            pos += 2
            if kind == 255:
                pos -= 1
                continue
            if kind in (0xd8, 0xd9, 0xda):
                break
            length, = struct.unpack_from(">H", data, pos)
            if length < 2 or pos + length > len(data):
                break
            if kind in (0xc0, 0xc1, 0xc2) and length >= 8:
                h, w = struct.unpack_from(">HH", data, pos + 3)
                return "jpg", w, h
            pos += length
    raise ValueError("Only embedded PNG and JPEG images are supported in the FBX Workbench.")


def collect_media(parsed, directory, max_pixels=MAX_PIXELS):
    objects = first(parsed, b"Objects")
    connections = first(parsed, b"Connections")
    if objects is None or connections is None:
        raise ValueError("The FBX has no object or connection table.")
    if len(objects.elems) > 8192:
        raise ValueError("The FBX object table exceeds the Workbench limit.")
    media = {}
    kind = {}
    aliases = {}
    embedded = {}
    refs = {}
    used_pixels = 0
    for node in objects.elems:
        if node.id not in (b"Video", b"Texture"):
            continue
        if node.props_type[:3] != b"LSS" or node.props[0] in kind or len(kind) >= 256:
            raise ValueError("Unsupported or ambiguous FBX media table.")
        identifier = node.props[0]
        kind[identifier] = node.id
        # Labels only: never resolve, stat, join or open an FBX path string.
        refs[identifier] = tuple(dict.fromkeys(
            e.props[0] for e in node.elems
            if e.id in (b"RelativeFilename", b"FileName", b"Filename")
            and e.props_type == b"S" and e.props[0]
        ))
        content = [e for e in node.elems if e.id == b"Content"]
        if len(content) > 1 or any(e.props_type != b"R" for e in content):
            raise ValueError("Unsupported FBX embedded media record.")
        if not content or not content[0].props[0]:
            continue
        data = content[0].props[0]
        key = hashlib.sha256(data).hexdigest()
        if key not in embedded:
            ext, w, h = dims(data)
            used_pixels += w * h
            if not (1 <= w <= 8192 and 1 <= h <= 8192) or used_pixels > max_pixels:
                raise ValueError("Embedded FBX textures exceed this import's pixel limit.")
            path = directory / (key + "." + ext)
            with path.open("xb") as file:
                file.write(data)
            embedded[key] = path, w, h
        media[identifier] = key
        for alias in refs[identifier]:
            aliases.setdefault(alias, set()).add(key)
    linked = {}
    for c in connections.elems:
        if c.id != b"C" or c.props_type[:3] != b"SLL" or c.props[0] != b"OO":
            continue
        left, right = c.props[1:3]
        if kind.get(left) == b"Video" and kind.get(right) == b"Texture":
            linked.setdefault(right, set()).add(left)
    for identifier in kind:
        if identifier in media:
            continue
        videos = linked.get(identifier)
        if videos:
            candidates = {media.get(v) for v in videos}
        else:
            candidates = {k for alias in refs[identifier] for k in aliases.get(alias, ())}
        if len(candidates) != 1 or None in candidates:
            raise ValueError("FBX points to external or ambiguous textures. Embed PNG/JPEG maps in the FBX; source paths are not read.")
        media[identifier] = next(iter(candidates))
    return media, embedded


def single_bone_animation(parsed):
    """One explicit stack/layer graph, with only one armature and its bones keyed.

    Called only for the direct Workbench inspection profile, after the same
    bounded structural/media scan. Ordinary import can still show inventory
    for every otherwise closed FBX. No raw identifiers become file paths.
    """
    objects = [e for e in parsed.elems if e.id == b"Objects"]
    connections = [e for e in parsed.elems if e.id == b"Connections"]
    if len(objects) != 1 or len(connections) != 1:
        return None
    nodes = {}
    types = {}
    for o in objects[0].elems:
        if o.props_type != b"LSS" or not 0 < o.props[0] <= 2**63 - 1 or o.props[0] in nodes:
            return None
        if (o.id == b"Constraint" or
                o.id == b"Deformer" and o.props[2] in (b"BlendShape", b"BlendShapeChannel")):
            return None
        nodes[o.props[0]] = o
        types.setdefault(o.id, []).append(o.props[0])
    stacks, layers = types.get(b"AnimationStack", ()), types.get(b"AnimationLayer", ())
    targets, curves = set(types.get(b"AnimationCurveNode", ())), set(types.get(b"AnimationCurve", ()))
    if len(stacks) != 1 or len(layers) != 1 or not targets or not curves:
        return None
    stack, layer = stacks[0], layers[0]
    linked_layer, channel_targets, used_channel_nodes, layer_connections = {}, {}, {}, 0
    model_parents = {}
    for c in connections[0].elems:
        if c.id != b"C" or c.props_type[:3] != b"SLL":
            continue
        method, child, parent = c.props[:3]
        if child == layer or parent == stack:
            if c.props_type != b"SLL" or method != b"OO" or (child, parent) != (layer, stack):
                return None
            layer_connections += 1
        if child in targets and method == b"OO":
            if c.props_type != b"SLL" or parent != layer or child in linked_layer:
                return None
            linked_layer[child] = parent
        if child in targets and method == b"OP":
            model = nodes.get(parent)
            if (c.props_type != b"SLLS" or model is None or model.id != b"Model"
                    or model.props[2] not in (b"LimbNode", b"Null", b"Root")
                    or c.props[3] not in (b"Lcl Translation", b"Lcl Rotation", b"Lcl Scaling")
                    or child in channel_targets):
                return None
            channel_targets[child] = (parent, c.props[3])
        if (c.props_type == b"SLL" and method == b"OO" and child in nodes and parent in nodes
                and nodes[child].id == nodes[parent].id == b"Model" and nodes[child].props[2] == b"LimbNode"):
            model_parents.setdefault(child, []).append(parent)
        if child in curves:
            if (c.props_type != b"SLLS" or method != b"OP" or parent not in targets
                    or c.props[3] not in (b"d|X", b"d|Y", b"d|Z") or child in used_channel_nodes):
                return None
            used_channel_nodes[child] = (parent, c.props[3])
    if (layer_connections != 1 or set(linked_layer) != targets or set(channel_targets) != targets
            or set(used_channel_nodes) != curves or {n for n, _ in used_channel_nodes.values()} != targets
            or len(set(channel_targets.values())) != len(targets)
            or len(set(used_channel_nodes.values())) != len(curves)):
        return None
    keyed = {model for model, _ in channel_targets.values()}
    bones = {model for model in keyed if nodes[model].props[2] == b"LimbNode"}
    rig_targets = keyed - bones
    if not 1 <= len(bones) <= 256 or len(rig_targets) > 1:
        return None
    # The Blender exporter can bake transform tracks on the armature Object
    # as well. A keyed non-bone must be the single typed ancestor of EVERY
    # exact keyed bone, not a different animated null/mesh.
    if rig_targets:
        rig_target, = rig_targets
        for model in bones:
            for _ in range(256):
                parents = model_parents.get(model)
                if parents is None or len(parents) != 1:
                    return None
                model = parents[0]
                if model == rig_target:
                    break
                if nodes[model].props[2] != b"LimbNode":
                    return None
            else:
                return None
    return {"stackId": stack, "layerId": layer}


def open_closed(raw, directory, max_pixels=MAX_PIXELS, *, inspect_motion=False):
    version, blocks = envelope(raw)
    default_inflate = parse_fbx._decompress_and_insert_array
    try:
        parse_fbx._decompress_and_insert_array = inflate
        parsed = parse_fbx.parse(str(raw))
    finally:
        parse_fbx._decompress_and_insert_array = default_inflate
    if parsed[1] != version:
        raise ValueError("Inconsistent binary FBX version.")
    directory.mkdir()
    media, embedded = collect_media(parsed[0], directory, max_pixels)
    images = {}

    def from_embedded(_template, node, _basedir, _settings):
        key = media[node.props[0]]
        if key not in images:
            path, w, h = embedded[key]
            image = bpy.data.images.load(str(path), check_existing=False)
            if tuple(image.size) != (w, h) or not image.has_data:
                raise ValueError("Blender did not decode an embedded FBX image.")
            image.pack()
            if not image.packed_file:
                raise ValueError("Blender did not pack an embedded FBX image.")
            images[key] = image
        return images[key]

    def checked_tree(path, use_namedtuple=True):
        if path != str(raw) or not use_namedtuple:
            raise ValueError("Unexpected second FBX import source.")
        return parsed

    saved_parser = parse_fbx.parse
    saved_texture = import_fbx.blen_read_texture_image
    try:
        # Use the verified parse tree and replace the bundled source-path texture reader.
        parse_fbx.parse = checked_tree
        import_fbx.blen_read_texture_image = from_embedded
        bpy.ops.wm.read_factory_settings(use_empty=True)
        status = bpy.ops.import_scene.fbx(filepath=str(raw), use_image_search=False,
                                         use_custom_props=False, use_anim=True)
    finally:
        parse_fbx.parse = saved_parser
        import_fbx.blen_read_texture_image = saved_texture
    if "FINISHED" not in status:
        raise ValueError("Blender refused this binary FBX.")
    facts = {"sourceVersion": version, "blocks": blocks, "expandedBytes": raw.stat().st_size,
             "packedFileImages": len(images), "driverListsDisabled": 0}
    if inspect_motion:
        facts["animationGraph"] = single_bone_animation(parsed[0])
    return facts
