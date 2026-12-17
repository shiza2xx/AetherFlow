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


# Deliberately smaller than the general Workbench inventory. These are
# separate, provable single-layer takes, not a layer mixer or a batch bake.
MAX_PLAYABLE_STACKS = 8
MAX_PLAYABLE_KEYS = 400_000
FBX_V7_TICKS = 46_186_158_000
ANIMATION_IDS = (b"AnimationStack", b"AnimationLayer", b"AnimationCurveNode", b"AnimationCurve")


def project_animation(parsed, omitted):
    """A view of the checked parse tree; no binary FBX is rewritten."""
    objects = first(parsed, b"Objects")
    connections = first(parsed, b"Connections")
    selected_objects = objects._replace(elems=[n for n in objects.elems if n.props[0] not in omitted])
    selected_connections = connections._replace(
        elems=[c for c in connections.elems if c.props[1] not in omitted and c.props[2] not in omitted])
    return parsed._replace(elems=[selected_objects if n is objects else
                                  selected_connections if n is connections else n
                                  for n in parsed.elems])


def v7_timing(parsed):
    # Keep the verified stock clock. In particular, do not mistake an
    # explicitly declared V8/unknown TCDefinition for the default V7 clock.
    headers = [e for e in parsed.elems if e.id == b"FBXHeaderExtension"]
    if len(headers) != 1:
        return False
    versions = [e for e in headers[0].elems if e.id == b"FBXHeaderVersion"]
    flags = [e for e in headers[0].elems if e.id == b"OtherFlags"]
    if len(versions) != 1 or versions[0].props_type != b"I" or len(flags) > 1:
        return False
    if not flags:
        return True
    tc = [e for e in flags[0].elems if e.id == b"TCDefinition"]
    return not tc or (len(tc) == 1 and tc[0].props_type == b"I" and tc[0].props[0] == 127)


def multi_bone_animations(parsed):
    """Prove total, disjoint ownership BEFORE any take is projected.

    No shared/dangling/cross-wired layers or curves get silently dropped.
    A bone Model may legitimately be keyed by more than one distinct take.
    """
    import math

    objects = [e for e in parsed.elems if e.id == b"Objects"]
    connections = [e for e in parsed.elems if e.id == b"Connections"]
    if len(objects) != 1 or len(connections) != 1:
        return {}
    nodes, kind = {}, {}
    for o in objects[0].elems:
        if o.props_type != b"LSS" or not 0 < o.props[0] <= 2**63 - 1 or o.props[0] in nodes:
            return {}
        nodes[o.props[0]] = o
        if o.id in ANIMATION_IDS:
            if o.props[2]:
                return {}
            kind[o.props[0]] = o.id
    stacks = {i for i, k in kind.items() if k == b"AnimationStack"}
    if not 2 <= len(stacks) <= MAX_PLAYABLE_STACKS or not v7_timing(parsed):
        return {}

    owner, track_targets = {}, set()
    for c in connections[0].elems:
        # Restrict the multi profile to the stock typed object/property
        # connections, preserving every non-animation connection verbatim.
        if c.id != b"C" or c.props_type not in (b"SLL", b"SLLS"):
            return {}
        method, child, parent = c.props[:3]
        a, b = kind.get(child), kind.get(parent)
        if not a and not b:
            continue
        if a == b"AnimationCurveNode" and b is None and method == b"OP" and c.props_type == b"SLLS":
            if child in track_targets or parent not in nodes or nodes[parent].id != b"Model":
                return {}
            track_targets.add(child)
            continue
        if child in owner or not (
                c.props_type == b"SLL" and method == b"OO"
                and (a, b) in ((b"AnimationLayer", b"AnimationStack"),
                               (b"AnimationCurveNode", b"AnimationLayer"))
                or c.props_type == b"SLLS" and method == b"OP"
                and (a, b) == (b"AnimationCurve", b"AnimationCurveNode")):
            return {}
        owner[child] = parent
    if (set(owner) != set(kind) - stacks
            or track_targets != {i for i, k in kind.items() if k == b"AnimationCurveNode"}):
        return {}

    members = {i: {i} for i in stacks}
    layers = {}
    tick_bounds = {}
    key_total = 0
    for i, k in kind.items():
        if k == b"AnimationStack":
            continue
        if k == b"AnimationLayer":
            stack = owner[i]
            if stack in layers:
                return {}
            layers[stack] = i
        elif k == b"AnimationCurveNode":
            stack = owner[owner[i]]
        else:
            stack = owner[owner[owner[i]]]
            curve = nodes[i]
            time = [e for e in curve.elems if e.id == b"KeyTime"]
            value = [e for e in curve.elems if e.id == b"KeyValueFloat"]
            if (len(time) != 1 or time[0].props_type != b"l"
                    or len(value) != 1 or value[0].props_type != b"f"):
                return {}
            ts, vs = time[0].props[0], value[0].props[0]
            key_total += len(ts)
            if (not 1 <= len(ts) <= 3601 or key_total > MAX_PLAYABLE_KEYS
                    or len(vs) != len(ts) or not all(map(math.isfinite, vs))
                    or ts[0] < 0 or any(a >= b for a, b in zip(ts, ts[1:]))):
                return {}
            lo, hi = tick_bounds.get(stack, (ts[0], ts[-1]))
            tick_bounds[stack] = min(lo, ts[0]), max(hi, ts[-1])
        members[stack].add(i)

    if set(layers) != stacks or set(tick_bounds) != stacks:
        return {}
    result = {}
    for stack in sorted(stacks):
        layer = layers[stack]
        omitted = kind.keys() - members[stack]
        exact = single_bone_animation(project_animation(parsed, omitted))
        if exact != {"stackId": stack, "layerId": layer}:
            return {}
        raw_name = nodes[stack].props[1].split(b"\0\x01", 1)[0].decode("utf-8", "replace")
        caption = "".join(c for c in raw_name if c.isprintable()).strip()[:96] or "Clip"
        result[(stack, layer)] = (
            {**exact, "tickRange": tick_bounds[stack], "caption": caption},
            omitted,
        )
    return result


def open_closed(raw, directory, max_pixels=MAX_PIXELS, *, inspect_motion=False, motion_stack=None):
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
    graph = None
    choices = {}
    chosen = None
    import_tree = parsed
    if inspect_motion:
        graph = single_bone_animation(parsed[0])
        if graph is None:
            choices = multi_bone_animations(parsed[0])
    if motion_stack is not None:
        match = choices.get(motion_stack)
        if match is None:
            raise ValueError("The exact FBX stack or layer could not be verified. Reopen the model.")
        chosen, omitted = match
        projected = project_animation(parsed[0], omitted)
        graph = single_bone_animation(projected)
        if graph != {"stackId": chosen["stackId"], "layerId": chosen["layerId"]}:
            raise ValueError("The verified FBX animation projection changed.")
        import_tree = (projected, parsed[1])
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
        return import_tree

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
        facts["animationGraph"] = graph
        facts["animationChoices"] = [row for row, _ in choices.values()]
        facts["selectedAnimation"] = chosen
    return facts
