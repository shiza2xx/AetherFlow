"""Closed-file preflight for little-endian v1 BLEND containers (Blender 5.0–5.3).

Read block headers/SDNA only. Never open external paths from the container.
Blender's bundled _blendfile_header supplies its own header contract.
"""
import math
import re
import struct
from collections import defaultdict
from pathlib import Path

from _blendfile_header import BlendFileHeader

MAX_EXPANDED = 1536 * 1024 * 1024
MAX_BLOCKS = 600_000
# No linked IDs, external caches or sources, simulation/sequence data.
BLOCKED_IDS = {b"LI", b"ID", b"CF", b"MC", b"SO", b"VO", b"VF"}
LOCAL_MODIFIERS = {
    "ArmatureModifierData", "MirrorModifierData", "SubsurfModifierData",
    "SolidifyModifierData", "TriangulateModifierData", "BevelModifierData",
    "WeightedNormalModifierData", "DisplaceModifierData",
}
# Displace may sample a texture. All image blocks must still pass packed checks.
ARRAY = re.compile(rb"\[(\d+)\]")


def expand(source, decoded):
    with source.open("rb") as f, decoded.open("xb") as out:
        magic = f.read(7)
        f.seek(0)
        if magic == b"BLENDER":
            reader = f
        elif magic[:4] == b"\x28\xb5\x2f\xfd":
            import zstandard
            reader = zstandard.ZstdDecompressor().stream_reader(f, read_across_frames=True)
        else:
            raise ValueError("Expected a Blender 5.x BLEND (uncompressed or Zstandard).")
        size = 0
        while page := reader.read(1024 * 1024):
            size += len(page)
            if size > MAX_EXPANDED:
                raise ValueError("Expanded BLEND exceeds the workbench size limit.")
            out.write(page)
        if reader is not f:
            reader.close()
    return size


def dna_tables(data):
    pos = 0

    def take(n):
        nonlocal pos
        if n < 0 or pos + n > len(data):
            raise ValueError("Truncated BLEND SDNA.")
        value = data[pos:pos+n]
        pos += n
        return value

    def tag(expected):
        if take(4) != expected:
            raise ValueError("Unexpected BLEND SDNA table.")

    def number():
        n = struct.unpack("<I", take(4))[0]
        if n > 100_000:
            raise ValueError("Oversized BLEND SDNA table.")
        return n

    def strings():
        nonlocal pos
        result = []
        for _ in range(number()):
            end = data.find(b"\0", pos)
            if end < 0:
                raise ValueError("Truncated BLEND SDNA string.")
            result.append(data[pos:end])
            pos = end + 1
        take((-pos) % 4)
        return result

    tag(b"SDNA")
    tag(b"NAME")
    names = strings()
    tag(b"TYPE")
    types = strings()
    tag(b"TLEN")
    lengths = struct.unpack("<" + "H" * len(types), take(2 * len(types)))
    take((-pos) % 4)
    tag(b"STRC")
    tables = []
    for _ in range(number()):
        t, count = struct.unpack("<HH", take(4))
        fields = {}
        offset = 0
        for _ in range(count):
            ft, name = struct.unpack("<HH", take(4))
            decl = names[name]
            pointer = decl.startswith((b"*", b"(*"))
            n = (8 if pointer else lengths[ft]) * math.prod(int(x) for x in ARRAY.findall(decl))
            fields[decl.split(b"[", 1)[0].decode("ascii")] = (offset, n)
            offset += n
        tables.append((types[t].decode("ascii"), fields if offset == lengths[t] else None, lengths[t]))
    return tables


def inspect_closed(source, decoded, packed_image_guard=None):
    file_size = expand(source, decoded)
    ids = defaultdict(list)
    by_address = {}
    collided = set()
    inventory = []
    blocks = 0
    dna = None
    with decoded.open("r+b") as f:
        header = BlendFileHeader(f)
        if (header.file_format_version != 1 or not header.is_little_endian
                or not 500 <= header.version <= 503):
            raise ValueError("Workbench currently accepts self-contained files saved by Blender 5.0–5.3 only.")
        end = False
        for _ in range(MAX_BLOCKS):
            raw = f.read(32)
            if len(raw) != 32:
                raise ValueError("Truncated BLEND block.")
            code, sdna, address, size, number = struct.unpack("<4siQqq", raw)
            code = code.rstrip(b"\0")
            if size < 0 or f.tell()+size > file_size or number < 0:
                raise ValueError("Invalid BLEND block extent.")
            if code in BLOCKED_IDS:
                kind = code.decode("ascii", "replace")
                raise ValueError(f"Non-local or unsupported BLEND data block ({kind}). Use a self-contained copy.")
            if code == b"ENDB":
                if size or f.tell() != file_size:
                    raise ValueError("Invalid BLEND end block.")
                end = True
                break
            block = (f.tell(), size, sdna, number, code)
            blocks += 1
            inventory.append(block)
            if address:
                if address in by_address:
                    collided.add(address)
                by_address[address] = block
            if code in {b"IM", b"OB", b"TX", b"SC"}:
                ids[code].append(block)
            if code == b"DNA1":
                if dna is not None or not 0 < size <= 32*1024*1024:
                    raise ValueError("Invalid BLEND SDNA block.")
                dna = f.read(size)
            else:
                f.seek(size, 1)
        if not end or dna is None:
            raise ValueError("Missing or oversized BLEND block inventory.")
        structs = dna_tables(dna)

        def resolve(address):
            if address in collided or address not in by_address:
                raise ValueError("Ambiguous or missing BLEND dependency pointer.")
            return by_address[address]

        def data_block(block, name=None):
            pos, size, sdna, count, _ = block
            if not 0 <= sdna < len(structs):
                raise ValueError("Invalid BLEND SDNA reference.")
            variant, fields, width = structs[sdna]
            if ((name is not None and variant != name) or not fields or count != 1
                    or size != width or not 0 < size <= 65536):
                raise ValueError("Unreviewed BLEND data block: " + variant)
            f.seek(pos)
            return f.read(size), fields, variant

        def field(blob, fields, name, fmt):
            off, length = fields[name]
            if length != struct.calcsize(fmt):
                raise ValueError("Invalid BLEND field size: " + name)
            return struct.unpack_from(fmt, blob, off)

        def pointer(blob, fields, name):
            return field(blob, fields, name, "<Q")[0]

        packed = 0
        for block in ids[b"IM"]:
            blob, fields, _ = data_block(block, "Image")
            source_kind = field(blob, fields, "source", "<h")[0]
            if source_kind in (4, 5):  # Generated and Viewer have no external file source.
                continue
            if source_kind != 1:
                raise ValueError("Images must be generated or packed single-file maps, not movies, sequences or UDIMs.")
            first, last = field(blob, fields, "packedfiles", "<QQ")
            old = pointer(blob, fields, "*packedfile")
            if not (first and first == last):
                raise ValueError("Unpacked or multi-file texture. Pack resources into a standalone BLEND first.")
            entry, entry_fields, _ = data_block(resolve(first), "ImagePackedFile")
            if pointer(entry, entry_fields, "*next") or pointer(entry, entry_fields, "*prev"):
                raise ValueError("Only one embedded file per image is supported.")
            pack_pointer = pointer(entry, entry_fields, "*packedfile")
            if old and old != pack_pointer:
                raise ValueError("Ambiguous packed texture record.")
            image, image_fields, _ = data_block(resolve(pack_pointer), "PackedFile")
            pos, size, _, _, code = resolve(pointer(image, image_fields, "*data"))
            used = field(image, image_fields, "size", "<i")[0]
            if code != b"DATA" or not 0 < used <= size or size-used > 8:
                raise ValueError("Missing embedded texture payload.")
            if packed_image_guard is not None:
                f.seek(pos)
                packed_image_guard(f, used)
            packed += 1

        for block in ids[b"SC"]:
            blob, fields, _ = data_block(block, "Scene")
            editor = pointer(blob, fields, "*ed")
            if editor:
                edit, edit_fields, _ = data_block(resolve(editor), "Editing")
                if any(field(edit, edit_fields, "seqbase", "<QQ")) or pointer(edit, edit_fields, "*current_meta_strip"):
                    raise ValueError("Timeline media is not inspected.")
            if pointer(blob, fields, "*rigidbody_world"):
                raise ValueError("Scene simulation caches are not inspected.")

        for block in ids[b"TX"]:
            blob, fields, _ = data_block(block, "Text")
            if pointer(blob, fields, "*name"):
                raise ValueError("External text blocks are not supported. Use a self-contained BLEND.")

        for block in ids[b"OB"]:
            blob, fields, _ = data_block(block, "Object")
            if (field(blob, fields, "particlesystem", "<QQ")[0]
                    or pointer(blob, fields, "*rigidbody_object")
                    or pointer(blob, fields, "*rigidbody_constraint")
                    or field(blob, fields, "greasepencil_modifiers", "<QQ")[0]):
                raise ValueError("Workbench does not evaluate physics, particles, or Grease Pencil modifiers.")
            head, last = field(blob, fields, "modifiers", "<QQ")
            seen = set()
            while head:
                if head in seen or len(seen) >= 128:
                    raise ValueError("Invalid modifier stack.")
                seen.add(head)
                obj, mod_fields, name = data_block(resolve(head))
                if name not in LOCAL_MODIFIERS or mod_fields.get("modifier", (-1, 0))[0] != 0:
                    raise ValueError("Unsupported modifier in read-only preview: " + name)
                head = struct.unpack_from("<Q", obj, 0)[0]
            if bool(seen) != bool(last) or (last and last not in seen):
                raise ValueError("Invalid modifier stack endpoints.")

        disabled = 0
        for block in inventory:
            if not 0 <= block[2] < len(structs) or structs[block[2]][0] != "AnimData":
                continue
            blob, fields, _ = data_block(block, "AnimData")
            off, size = fields["drivers"]
            if size != 16:
                raise ValueError("Unrecognized driver list layout.")
            if any(blob[off:off+16]):
                # Clear the driver references in the disposable decode only,
                # before Blender can evaluate even a simple expression.
                f.seek(block[0] + off)
                f.write(b"\0"*16)
                disabled += 1
        return {"sourceVersion":header.version,"blocks":blocks,"packedFileImages":packed,
                "driverListsDisabled":disabled,"expandedBytes":file_size}
