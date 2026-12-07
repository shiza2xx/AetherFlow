#!/usr/bin/env python3
"""Compare the native viewer MCP with the GLB and check it does not write."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import tempfile

from smoke_unity_draft_mcp import Client, snapshot


def emit(p, data):
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(data), encoding="utf-8")


def sha(p):
    with p.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def review(folder, selected):
    (folder / "objects").mkdir(parents=True)
    props = dict(current=None, candidate=None, previous=None)
    for slot, path in selected.items():
        key = sha(path)
        out = folder / "objects" / (key + ".glb")
        shutil.copyfile(path, out)
        props[slot] = dict(name=path.name, id=key)
    emit(folder / "review.json", dict(format=1, review=props))
    return props


def glb_baseline(path):
    with path.open("rb") as f:
        header = f.read(12)
        assert header[:4] == b"glTF"
        size, kind = struct.unpack("<I4s", f.read(8))
        assert kind == b"JSON"
        d = json.loads(f.read(size))
    nodes = d["nodes"]
    queue = list(d["scenes"][d.get("scene", 0)]["nodes"])
    tris = pr = vs = 0
    joint_ids = set()
    for i in queue:
        node = nodes[i]
        queue.extend(node.get("children", []))
        if "skin" in node:
            joint_ids.update(d["skins"][node["skin"]]["joints"])
        if "mesh" not in node:
            continue
        for primitive in d["meshes"][node["mesh"]]["primitives"]:
            pr += 1
            count = d["accessors"][primitive["attributes"]["POSITION"]]["count"]
            vs += count
            tris += (d["accessors"][primitive["indices"]]["count"] if "indices" in primitive else count) // 3
    return (tris, pr, vs, len(joint_ids), len(d.get("animations", [])), len(d.get("materials", [])))


def run(binary, parent, character, asset, alternative):
    aid, bid = "project-InspectAlpha", "project-InspectBetaa"
    cid, pid = "character-AABBCC", "asset-DDEEFF"
    alpha, beta = parent / "alpha", parent / "beta"
    for folder, project_id, name in [(alpha, aid, "Inspection Workshop"), (beta, bid, "Independent Workshop")]:
        emit(folder / "aetherflow-project.json", dict(format=1, id=project_id, name=name))
        emit(folder / "characters.json", dict(format=1, catalog=dict(active=cid, entries=[
            dict(id=cid, name="Atelier R16 QA", stage="review", references=[], exported=None)
        ])))
        emit(folder / "assets.json", dict(format=1, catalog=dict(active=pid, entries=[
            dict(id=pid, name="Ruined Arch QA", kind="modular")
        ])))
    ch = review(alpha / "characters" / cid, {"current": character})
    first = review(alpha / "assets" / pid, {"current": asset, "candidate": alternative})
    second = review(beta / "assets" / pid, {"current": alternative, "previous": asset})
    before_a, before_b = snapshot(alpha), snapshot(beta)

    def verify(client, project_id, model_id, slot, revision, path):
        q = dict(projectId=project_id, id=model_id, slot=slot, expectedSha256=revision["id"])
        result = client.call("viewer_inspect", q)
        assert result["revision"]["sha256"] == revision["id"] and result["revision"]["slot"] == slot, result
        g = result["geometry"]
        t, p, v, j, a, m = glb_baseline(path)
        assert (g["triangleCount"], g["primitiveParts"]["count"], g["vertexCount"], g["jointCount"],
                g["declaredClips"]["count"], g["materials"]["count"]) == (t,p,v,j,a,m), result
        assert not g["playbackVerified"]
        assert all(g["bounds"]["max"][i] >= g["bounds"]["min"][i] for i in range(3)), result
        for k in ("primitiveParts", "meshNodes", "materials", "declaredClips"):
            rows = g[k]
            assert len(rows["entries"]) == min(32, rows["count"])
            assert rows["truncated"] == (rows["count"] > 32)
        assert "path" not in json.dumps(result).lower(), result
        return q, result

    with Client(binary, alpha) as a, Client(binary, beta) as b:
        action = next(t for t in a.rpc("tools/list")["tools"] if t["name"] == "viewer_inspect")
        assert action["annotations"]["readOnlyHint"]
        assert a.call("guided_workflow_get", {"id": cid})["reviewSlots"] == ch
        assert a.call("asset_get", {"id": pid})["review"] == first
        char_q, char_o = verify(a, aid, cid, "current", ch["current"], character)
        q, asset_o = verify(a, aid, pid, "current", first["current"], asset)
        verify(a, aid, pid, "candidate", first["candidate"], alternative)
        verify(b, bid, pid, "previous", second["previous"], asset)
        b.call("viewer_inspect", q, fail="project does not match")
        a.call("viewer_inspect", q | {"projectId": bid}, fail="project does not match")
        a.call("viewer_inspect", q | {"id": "asset-XxYyZz"}, fail="not found")
        a.call("viewer_inspect", q | {"slot": "previous"}, fail="slot is empty")
        a.call("viewer_inspect", char_q | {"expectedSha256": first["current"]["id"]}, fail="does not match")
        assert snapshot(alpha) == before_a and snapshot(beta) == before_b

        stored = alpha / "assets" / pid / "objects" / (first["current"]["id"] + ".glb")
        orig = stored.read_bytes()
        stored.write_bytes(orig + b"bad")
        a.call("viewer_inspect", q, fail="stored GLB does not match")
        assert stored.read_bytes() == orig + b"bad"
        if os.name == "posix":
            stored.unlink()
            stored.symlink_to(beta / "assets" / pid / "objects" / stored.name)
            a.call("viewer_inspect", q, fail="unsafe")
            assert stored.is_symlink()
            stored.unlink()
        stored.write_bytes(orig)
        assert snapshot(alpha) == before_a and snapshot(beta) == before_b

    with Client(binary, alpha) as a:
        assert a.call("viewer_inspect", char_q) == char_o
    emit(parent / "inspection-proof.json", {"character": char_o, "asset": asset_o})
    print("PASS:", char_o["geometry"]["triangleCount"], "character triangles;",
          char_o["geometry"]["jointCount"], "joints;",
          char_o["geometry"]["declaredClips"]["count"], "declared clips;",
          asset_o["geometry"]["triangleCount"], "asset triangles.")
    print("Three review slots, unchanged snapshots, and foreign/symlink/corrupt/mismatched rejection verified.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("character", type=Path)
    cli.add_argument("asset", type=Path)
    cli.add_argument("alternative", type=Path)
    cli.add_argument("--fixture", type=Path)
    args = cli.parse_args()
    paths = [getattr(args, name).resolve(strict=True) for name in ("binary", "character", "asset", "alternative")]
    if args.fixture:
        run(paths[0], args.fixture.resolve(), *paths[1:])
    else:
        with tempfile.TemporaryDirectory() as tmp:
            run(paths[0], Path(tmp), *paths[1:])
