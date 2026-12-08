"""Private, read-only mapping from Blender vertex order to original GLB accessors."""
import json
import struct

from asset_working_copy import open_glb, snapshot

TAG = "_AETHERFLOW_POSITION_RETURN_ID"


def position_patch(root, source, name, live, live_state, protected_state, object_mesh, coordinates, before, after):
    raw = source.read_bytes()
    size, kind = struct.unpack_from("<I4s", raw, 12)
    if kind != b"JSON":
        raise ValueError("Missing source JSON.")
    doc = json.loads(raw[20:20+size])
    bsize, kind = struct.unpack_from("<I4s", raw, 20+size)
    if kind != b"BIN\0" or 28 + size + bsize != len(raw):
        raise ValueError("Expected one GLB BIN chunk.")
    bin = bytearray(raw[28+size:])
    nodes = [(i, o["mesh"]) for i, o in enumerate(doc["nodes"])
             if o.get("name") == name and "mesh" in o]
    if len(nodes) != 1:
        raise ValueError("The exact Blender object must have one original GLB node name.")
    node, mesh_id = nodes[0]
    prims = doc["meshes"][mesh_id]["primitives"]
    if sum(o.get("mesh") == mesh_id for o in doc["nodes"]) != 1:
        raise ValueError("Cannot return positions for an instanced GLB mesh.")
    rows = []
    position_ids = set()
    for p in prims:
        attrs = p["attributes"]
        if TAG in attrs:
            raise ValueError("Original GLB already uses the reserved position audit tag.")
        index = attrs["POSITION"]
        acc = doc["accessors"][index]
        view = doc["bufferViews"][acc["bufferView"]]
        count = acc["count"]
        if (acc["type"], acc["componentType"]) != ("VEC3", 5126) or "sparse" in acc                 or acc.get("normalized") or index in position_ids or not 1 <= count <= 750_000                 or len(rows) + count > 750_000:
            raise ValueError("Geometry return requires distinct bounded dense FLOAT POSITION accessors.")
        position_ids.add(index)
        start = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
        stride = view.get("byteStride", 12)
        for k in range(count):
            old = struct.unpack_from("<3f", raw, 28+size+start+k*stride)
            rows.append((index, k, old))
        # Integer ids are exact in float32 for this bounded vertex budget.
        tag = struct.pack(f"<{count}f", *range(len(rows)-count+1, len(rows)+1))
        attrs[TAG] = len(doc["accessors"])
        doc["accessors"].append({"bufferView":len(doc["bufferViews"]), "componentType":5126,
                                 "count":count, "type":"SCALAR"})
        doc["bufferViews"].append({"buffer":0, "byteOffset":len(bin),
                                   "byteLength":len(tag), "target":34962})
        bin += tag
    doc["buffers"][0]["byteLength"] = len(bin)
    j = json.dumps(doc, separators=(",", ":"), allow_nan=False).encode()
    j += b" " * (-len(j) % 4)
    tagged = root / "tagged.glb"
    with tagged.open("xb") as f:
        f.write(struct.pack("<4sII", b"glTF", 2, 28+len(j)+len(bin)))
        f.write(struct.pack("<I4s", len(j), b"JSON"))
        f.write(j)
        f.write(struct.pack("<I4s", len(bin), b"BIN\0"))
        f.write(bin)
    open_glb(tagged)
    mesh = object_mesh(name)
    attr = mesh.attributes.get(TAG)
    if not attr or attr.domain != "POINT" or attr.data_type != "FLOAT":
        raise ValueError("Blender did not preserve the mapping of original position indices.")
    ids = [row.value for row in attr.data]
    mesh.attributes.remove(attr)
    if (len(ids)*3 != len(before) or len(set(ids)) != len(ids)
            or any(t != int(t) or not 1 <= t <= len(rows) for t in ids)
            or coordinates(mesh) != before or snapshot() != live or protected_state() != live_state):
        raise ValueError("The temporary position mapping changed the verified source scene.")
    records = bytearray()
    for i, tag_id in enumerate(ids):
        acc, j, old = rows[int(tag_id)-1]
        x, y, z = old
        # Default glTF +Y up, Blender +Z up. Verify the base for every
        # mapped vertex; do not infer an axis from visually similar geometry.
        if tuple(before[3*i:3*i+3]) != (x, -z, y):
            raise ValueError("The Blender and GLB position bases do not match exactly.")
        vx, vy, vz = after[3*i:3*i+3]
        new = (vx, vz, -vy)
        if old != new:
            records += struct.pack("<II6f", acc, j, *old, *new)
    (root / "position-return.bin").write_bytes(records)
    return node
