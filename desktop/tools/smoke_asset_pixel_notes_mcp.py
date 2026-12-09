#!/usr/bin/env python3
"""Exercise native saved asset pixel notes over the real read-only MCP transport."""
import argparse
import copy
import hashlib
import json
from pathlib import Path
import struct
import tempfile
import zlib

from smoke_asset_job_queries import emit, snapshot
from smoke_unity_draft_mcp import Client

TOOL = "texture_annotation_list"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def png_chunk(tag, body):
    return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))


def glb(width):
    img = (b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0))
           + png_chunk(b"IDAT", zlib.compress((b"\x00" + b"\x80\x80\xff" * 2) * 2))
           + png_chunk(b"IEND", b""))
    # Use one embedded image with two distinct material bindings (the current viewer supports UV 0).
    positions = struct.pack("<9f", 0, 0, 0, width, 0, 0, 0, 1, 0)
    uv0 = struct.pack("<6f", 0, 0, 1, 0, 0, 1)
    offset = len(positions) + len(uv0)
    payload = positions + uv0 + img
    doc = dict(
        asset=dict(version="2.0"), scene=0, scenes=[dict(nodes=[0])], nodes=[dict(mesh=0)],
        meshes=[dict(primitives=[dict(attributes={"POSITION": 0, "TEXCOORD_0": 1}, material=i) for i in range(2)])],
        materials=[dict(name=f"Material {i}", pbrMetallicRoughness=dict(
            baseColorTexture=dict(index=0, texCoord=0))) for i in range(2)],
        textures=[dict(source=0)], images=[dict(name="Shared image", bufferView=2, mimeType="image/png")],
        buffers=[dict(byteLength=len(payload))],
        bufferViews=[dict(buffer=0, byteOffset=p, byteLength=n)
                     for p, n in [(0, 36), (36, 24), (offset, len(img))]],
        accessors=[dict(bufferView=0, componentType=5126, count=3, type="VEC3",
                        min=[0, 0, 0], max=[width, 1, 0])]
        + [dict(bufferView=1, componentType=5126, count=3, type="VEC2")],
    )
    header = json.dumps(doc).encode()
    header += b" " * (-len(header) % 4)
    payload += b"\0" * (-len(payload) % 4)
    return (struct.pack("<4sIIII", b"glTF", 2, 28 + len(header) + len(payload), len(header), 0x4E4F534A)
            + header + struct.pack("<II", len(payload), 0x004E4942) + payload), digest(img)


def run(binary, temp):
    a, b = temp / "alpha", temp / "beta"
    aid, bid = "project-ReviewAlpha1", "project-ReviewBeta12"
    card, other = "asset-Abc123", "asset-Def456"
    model_a, image = glb(1)
    model_b, img_b = glb(2)
    model_c, img_c = glb(3)
    assert image == img_b == img_c
    sha_a, sha_b, sha_c = map(digest, (model_a, model_b, model_c))
    revisions = [dict(id=h, name="Same.glb") for h in (sha_a, sha_b, sha_c)]
    previous, candidate, displaced = revisions
    live = dict(current=previous, candidate=candidate, previous=None)
    promoted = dict(current=candidate, candidate=None, previous=previous)

    def filepath(root, asset, sha):
        return root / "assets" / asset / "objects" / (sha + ".glb")

    def set_review(root, asset, review):
        emit(root / "assets" / asset / "review.json", dict(format=1, review=review))

    for root, project in ((a, aid), (b, bid)):
        root.mkdir()
        emit(root / "aetherflow-project.json", dict(format=1, id=project, name="Texture notes fixture"))
        emit(root / "assets.json", dict(format=1, catalog=dict(active=other, entries=[
            dict(id=asset, name="Same prop", kind="prop", approved=None) for asset in (card, other)
        ])))
        for asset in (card, other):
            folder = filepath(root, asset, sha_b).parent
            folder.mkdir(parents=True)
            for sha, model in zip((sha_a, sha_b, sha_c), (model_a, model_b, model_c)):
                filepath(root, asset, sha).write_bytes(model)
            set_review(root, asset, live)

    index = a / "workbench-asset-texture-notes.json"

    def note(i, binding, point, text):
        sel = dict(materialIndex=binding, imageIndex=0, texCoord=0, request=dict(
            sourceSha256=sha_b, material=f"Material {binding}", channel="base-color",
            node="glTF texture 1", image="Shared image", width=2, height=2, colorSpace="sRGB (glTF)",
            payloadSha256=image))
        return dict(id=i, key=dict(asset=card, glb=sha_b, map=sel), x=point[0], y=point[1], text=text)

    blocks = [note(3, 0, (1, 0), "Texture seam"), note(5, 1, (0, 1), "Stain after bake")]
    saved = dict(revision=5, notes=blocks)
    call = dict(projectId=aid, assetId=card, slot="candidate", expectedSha256=sha_b)
    current = call | {"slot": "current"}
    with Client(binary, a) as client, Client(binary, b) as foreign:
        tools = {t["name"]: t["annotations"] for t in client.rpc("tools/list")["tools"]}
        assert tools[TOOL]["readOnlyHint"] and tools[TOOL]["idempotentHint"]
        assert "texture_annotation_get" not in tools
        assert "texture_annotation_prepare_repair" not in tools

        def get(req, fail=None):
            before = snapshot(a)
            out = client.call(TOOL, req, fail=fail)
            assert snapshot(a) == before
            if out is not None:
                assert str(a) not in json.dumps(out)
                assert out["byteVerification"] == "sha256Matched"
                assert not out["brushDraftsIncluded"] and not out["legacyOperationsIncluded"]
            return out

        assert get(call)["notes"] == []
        emit(index, saved)
        out = get(call)
        rows = out["notes"]
        assert [(v["noteId"], v["x"], v["y"], v["text"]) for v in rows] == [
            (n["id"], n["x"], n["y"], n["text"]) for n in blocks]
        assert [x["binding"] for x in rows] == [n["key"]["map"] for n in blocks]
        assert {x["binding"]["materialIndex"] for x in rows} == {0, 1}
        assert {x["binding"]["texCoord"] for x in rows} == {0}
        assert {x["binding"]["request"]["payloadSha256"] for x in rows} == {image}
        page = get(call | {"limit": 1})
        assert page["notes"] == rows[:1]
        assert page["pagination"] == dict(offset=0, limit=1, total=2, nextOffset=1)
        assert get(call | {"limit": 1, "offset": 1})["notes"] == rows[1:]
        assert get(call | {"offset": 512})["notes"] == []
        assert get(call | {"assetId": other})["notes"] == []
        foreign.call(TOOL, call, fail="project does not match")
        assert foreign.call(TOOL, call | {"projectId": bid})["notes"] == []
        get(call | {"path": "/tmp/not-managed"}, "unknown argument")
        get(call | {"limit": 0}, "limit")
        get(call | {"slot": "previous"}, "current or candidate")
        get(current, "selected slot")
        model_path = filepath(a, card, sha_b)
        model_path.write_bytes(bytes([model_b[0] ^ 1]) + model_b[1:])
        get(call, "GLB bytes")
        model_path.write_bytes(model_b)

        # A globally well-formed index with an invalid second note is refused,
        # even when the caller requests only the first page.
        for patch in ({"texCoord": 1}, {"imageIndex": 1}):
            forged = copy.deepcopy(saved)
            forged["notes"][1]["key"]["map"].update(patch)
            emit(index, forged)
            get(call | {"limit": 1}, "does not match the active GLB binding")
        emit(index, saved)
        set_review(a, card, promoted)
        get(call, "selected slot")
        result = get(current)
        assert result["notes"] == rows

    with Client(binary, a) as client:
        before = snapshot(a)
        assert client.call(TOOL, current) == result
        assert snapshot(a) == before
        set_review(a, card, dict(current=displaced, candidate=None, previous=candidate))
        client.call(TOOL, current, fail="selected slot")
        assert client.call(TOOL, current | {"expectedSha256": sha_c})["notes"] == []
    print("PASS: native pixel notes stdio; exact project/card/GLB/UV bindings, pagination, "
          "promotion preserves same notes, different GLB with same image does not, tamper refused, no writes.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    opt = cli.parse_args()
    with tempfile.TemporaryDirectory() as td:
        run(opt.binary.resolve(strict=True), Path(td))
