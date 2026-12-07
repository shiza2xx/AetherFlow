#!/usr/bin/env python3
"""Exercise the initial mesh-pair return using saved native routes and real GLBs."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import tempfile

from smoke_color_view_mcp import CHAR, DECOY
from smoke_rig_handoff_mcp import emit
from smoke_unity_draft_mcp import Client

TOOL = "guided_mesh_pair_stage"


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def inventory(root):
    return {
        str(path.relative_to(root)): (
            ("link", os.readlink(path)) if path.is_symlink() else
            ("dir",) if path.is_dir() else
            ("file", digest(path))
        ) for path in root.rglob("*")
    }


def file_input(path):
    return {"fileName": path.name, "expectedSha256": digest(path)}


def setup(root, marker, fixture, head, body):
    emit(root / "aetherflow-project.json", dict(format=1, id=marker, name="Same Studio"))
    card = root / "characters" / CHAR
    src = json.loads((fixture / "production.json").read_bytes())
    original_catalog = json.loads((fixture.parent.parent / "characters.json").read_bytes())
    refs = original_catalog["catalog"]["entries"][0]["references"]
    emit(root / "characters.json", dict(format=1, catalog=dict(active=DECOY, entries=[
        dict(id=cid, name="Same Character", stage="references", references=refs, exported=None)
        for cid in (CHAR, DECOY)
    ])))
    for folder in ("references", "production-files"):
        (card / folder).mkdir(parents=True)
    for record in refs:
        filename = record["id"] + "." + record["extension"]
        shutil.copyfile(fixture / "references" / filename, card / "references" / filename)
    images = {k: v for k, v in src["items"].items() if k.startswith(("depth-", "reference-"))}
    assert len(images) == 16
    for records in images.values():
        for value in records:
            name = value["sha256"] + "." + value["extension"]
            dst = card / "production-files" / name
            if not dst.exists():
                shutil.copyfile(fixture / "production-files" / name, dst)
            assert digest(dst) == value["sha256"]
    index = card / "production.json"
    route = dict(format=1, revision=19, completed=4, items=images, source=src["source"], floors={})
    emit(index, route)
    emit(root / "characters" / DECOY / "production.json", route | {"completed": 3})
    inbox = root / "production-model-inbox"
    inbox.mkdir()
    head_file, body_file = inbox / "Head.glb", inbox / "Body.GLB"
    shutil.copyfile(head, head_file)
    shutil.copyfile(body, body_file)
    args = dict(projectId=marker, characterId=CHAR, expectedRevision=19,
                expectedSourceSha256s=route["source"], head=file_input(head_file), body=file_input(body_file))
    return args, index, head_file, body_file


def send(client, args, error=None):
    raw = client.rpc("tools/call", {"name": TOOL, "arguments": args})
    envelope = json.loads(raw["content"][0]["text"])
    assert raw["isError"] == bool(error) and envelope["ok"] != bool(error), envelope
    assert "production-files" not in json.dumps(envelope) and '"path"' not in json.dumps(envelope)
    if error:
        assert error in envelope["error"]["message"], envelope
        return None
    return envelope["data"]


def with_external_buffer(source, target):
    raw = source.read_bytes()
    length, kind = struct.unpack_from("<I4s", raw, 12)
    assert kind == b"JSON"
    doc = json.loads(raw[20:20 + length])
    doc["buffers"][0]["uri"] = "missing.bin"
    new = json.dumps(doc, separators=(",", ":")).encode()
    new += b" " * (-len(new) % 4)
    unchanged = raw[20 + length:]
    target.write_bytes(struct.pack("<4sII", b"glTF", 2, 20 + len(new) + len(unchanged))
                       + struct.pack("<I4s", len(new), b"JSON") + new + unchanged)


def run(binary, parent, fixture, real_head, real_body, small_head, small_body):
    alpha, beta = parent / "alpha", parent / "beta"
    q1, i1, h1, b1 = setup(alpha, "project-MeshPairZero", fixture, real_head, real_body)
    q2, i2, h2, b2 = setup(beta, "project-MeshPairNext", fixture, small_head, small_body)
    start_a, start_b = inventory(alpha), inventory(beta)
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        meta = next(t for t in a.rpc("tools/list")["tools"] if t["name"] == TOOL)
        assert not meta["annotations"]["readOnlyHint"]
        assert not meta["inputSchema"]["properties"]["head"]["additionalProperties"]
        initial = a.call("guided_workflow_get", {"id": CHAR})
        assert initial["next"]["key"] == "receive-mesh"
        found = initial["meshPairReturn"]
        assert found["bothSlotsEmpty"] and set(found["emptySlots"]) == {"mesh-head", "mesh-body"}
        assert found["expectedSourceSha256s"] == q1["expectedSourceSha256s"]
        assert found["maxInputBytes"] == 192 * 1024 * 1024
        send(b, q1, "does not match this session")
        send(a, q1 | {"expectedRevision": 18}, "revision changed")
        send(a, q1 | {"expectedSourceSha256s": ["1" * 64]}, "source binding changed")
        send(a, q1 | {"characterId": DECOY}, "active production stage")
        send(a, q1 | {"characterId": "character-ZZZZZZ"}, "Character not found")
        send(a, q1 | {"body": q1["head"]}, "distinct GLB files")
        send(a, q1 | {"body": q1["body"] | {"slot": "segmented-body"}}, "Invalid mesh pair staging")
        for filename, message in [("../Body.glb", "plain file name"),
                                  ("some\\Body.glb", "plain file name"),
                                  ("Body.zip", "ZIP and other formats")]:
            send(a, q1 | {"body": q1["body"] | {"fileName": filename}}, message)
        send(a, q1 | {"body": q1["body"] | {"expectedSha256": "0" * 64}}, "SHA-256 or size")
        assert inventory(alpha) == start_a and inventory(beta) == start_b

        external = b2.with_name("External.glb")
        with_external_buffer(b2, external)
        changed = inventory(beta)
        send(b, q2 | {"body": file_input(external)}, "self-contained GLB")
        assert inventory(beta) == changed
        external.unlink()
        broken = b2.with_name("Broken.glb")
        with b2.open("rb") as file:
            broken.write_bytes(file.read(80))
        changed = inventory(beta)
        send(b, q2 | {"body": file_input(broken)}, "self-contained GLB")
        assert inventory(beta) == changed
        broken.unlink()
        if os.name == "posix":
            alias = b2.with_name("Alias.glb")
            for link in (os.symlink, os.link):
                link(b1, alias)
                changed = inventory(beta)
                send(b, q2 | {"body": q1["body"] | {"fileName": alias.name}}, "not a regular project-local copy")
                assert inventory(beta) == changed
                alias.unlink()
        huge = b2.with_name("Large.glb")
        with huge.open("wb") as file:
            file.truncate(found["maxInputBytes"])
        old = i2.read_bytes()
        files = set(i2.parent.rglob("*"))
        send(b, q2 | {"body": {"fileName": huge.name, "expectedSha256": "0" * 64}}, "192 MiB total")
        assert i2.read_bytes() == old and set(i2.parent.rglob("*")) == files
        huge.unlink()
        assert inventory(beta) == start_b and inventory(alpha) == start_a

        # Race two independently connected writers of the same scoped pair;
        # use the smaller real fixtures so concurrency remains inexpensive.
        with Client(binary, beta) as other, ThreadPoolExecutor(2) as pool:
            calls = [pool.submit(c.rpc, "tools/call", {"name": TOOL, "arguments": q2})
                     for c in (b, other)]
            raced = [f.result() for f in calls]
        assert sorted(x["isError"] for x in raced) == [False, True], raced
        assert all("production-files" not in json.dumps(x) for x in raced)
        beta_result = json.loads(next(x for x in raced if not x["isError"])["content"][0]["text"])["data"]

        for c, request, project, index, head, body, baseline in [
            (a, q1, alpha, i1, h1, b1, start_a), (b, q2, beta, i2, h2, b2, start_b)
        ]:
            result = send(c, request) if project == alpha else beta_result
            assert result["revision"] == 20 and result["stage"] == "receive-mesh"
            assert result["projectId"] == request["projectId"] and result["characterId"] == CHAR
            for flag in ("reviewApproved", "stageAdvanced", "providerOriginVerified", "anatomicalRoleVerified"):
                assert not result[flag]
            assert result["byteVerification"] == "sha256Matched"
            seen = c.call("guided_workflow_get", {"id": CHAR})
            assert not seen["meshPairReturn"]["bothSlotsEmpty"]
            assert seen["meshPairReturn"]["emptySlots"] == [] and seen["completed"] == 4
            allowed = {".characters.lock", f"characters/{CHAR}/.production.lock",
                       f"characters/{CHAR}/production.json"}
            for entry, slot, source in zip(result["models"], ("mesh-head", "mesh-body"), (head, body)):
                assert entry["slot"] == slot, entry
                art = entry["artifact"]
                assert art["sha256"] == digest(source) and art["bytes"] == source.stat().st_size
                assert art["triangles"] > 0 and seen["fileVersions"][slot] == [art]
                stored = index.parent / "production-files" / (art["sha256"] + ".glb")
                assert digest(stored) == art["sha256"]
                allowed.add(stored.relative_to(project).as_posix())
            now = inventory(project)
            assert {k for k in baseline.keys() | now.keys() if baseline.get(k) != now.get(k)} <= allowed
            send(c, request, "revision changed")
            send(c, request | {"expectedRevision": 20}, "Both mesh slots must be empty")
            assert inventory(project) == now

            # Half-filled via prior independent manual import: a fresh exact
            # revision still cannot fill or replace any part of the pair.
            correct = index.read_bytes()
            one = json.loads(correct)
            one["items"].pop("mesh-body")
            one["revision"] = 21
            emit(index, one)
            before_attempt = inventory(project)
            send(c, request | {"expectedRevision": 21}, "Both mesh slots must be empty")
            assert inventory(project) == before_attempt
            index.write_bytes(correct)
    with Client(binary, alpha) as a:
        reopened = a.call("guided_workflow_get", {"id": CHAR})
        assert reopened["completed"] == 4 and reopened["revision"] == 20
        assert {"mesh-head", "mesh-body"} <= reopened["fileVersions"].keys()
    print("QA-PASS: actual large model pair and independent second project; exact hashes and roles, "
          "bad second file/external dependency, links, input cap, concurrent writers, no auto approval")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("fixture", type=Path)
    cli.add_argument("models", nargs=4, type=Path)
    cli.add_argument("--scratch", type=Path)
    args = cli.parse_args()
    with tempfile.TemporaryDirectory(prefix="native-mesh-pair-", dir=args.scratch) as root:
        run(args.binary.resolve(strict=True), Path(root), args.fixture, *args.models)
