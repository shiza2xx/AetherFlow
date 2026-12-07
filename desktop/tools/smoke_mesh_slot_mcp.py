#!/usr/bin/env python3
"""Real stdio QA: one scoped file in one manual mesh slot, never a pair."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import tempfile

from smoke_mesh_pair_mcp import (
    CHAR, DECOY, Client, digest, emit, inventory, setup, with_external_buffer,
)

TOOL = "guided_mesh_slot_stage"


def command(base, slot, file):
    q = {key: value for key, value in base.items() if key != "head" and key != "body"}
    return q | {
        "slot": slot,
        "relativePath": f"production-model-inbox/{file.name}",
        "expectedSha256": digest(file),
    }


def send(client, args, error=None):
    raw = client.rpc("tools/call", {"name": TOOL, "arguments": args})
    result = json.loads(raw["content"][0]["text"])
    assert raw["isError"] == bool(error) and result["ok"] != bool(error), result
    assert "production-files" not in json.dumps(result) and '"path"' not in json.dumps(result)
    if error:
        assert error in result["error"]["message"], result
        return None
    return result["data"]


def stored_artifact(card, path, triangles=1):
    sha = digest(path)
    output = card / "production-files" / (sha + ".glb")
    if not output.exists():
        output.write_bytes(path.read_bytes())
    return dict(sha256=sha, original=path.name, extension="glb",
                bytes=path.stat().st_size, triangles=triangles)


def stage_segmented_rejected(index, small_h, small_b):
    route = json.loads(index.read_bytes())
    head, body = (stored_artifact(index.parent, p) for p in (small_h, small_b))
    route["completed"] = 6
    route["items"].update({"mesh-head": [head], "mesh-body": [body], "segmented-body": [body]})
    route["mesh_rejections"] = [dict(slot="segmented-body", version=0, sha256=body["sha256"])]
    emit(index, route)
    return route


def verify_response(response, req, file, revision, stage):
    assert response["projectId"] == req["projectId"]
    assert response["characterId"] == req["characterId"] == CHAR
    assert response["revision"] == revision and response["stage"] == stage
    assert response["byteVerification"] == "sha256Matched" and response["slot"] == req["slot"]
    assert all(not response[k] for k in (
        "reviewApproved", "stageAdvanced", "providerOriginVerified", "anatomicalRoleVerified",
    ))
    art = response["artifact"]
    assert art["sha256"] == digest(file) and art["bytes"] == file.stat().st_size
    assert art["original"] == file.name and art["triangles"] > 0
    return art


def run(binary, parent, fixture, real_head, real_body, small_head, small_body):
    alpha, beta = parent / "alpha", parent / "beta"
    q1, i1, h1, b1 = setup(alpha, "project-OneMeshAlpha", fixture, real_head, real_body)
    q2, i2, h2, b2 = setup(beta, "project-OneMeshBetaX", fixture, small_head, small_body)
    before_beta_route = stage_segmented_rejected(i2, h2, b2)
    a_request = command(q1, "mesh-head", h1)
    b_request = command(q2, "segmented-body", b2)
    start_a, start_b = inventory(alpha), inventory(beta)
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        meta = next(t for t in a.rpc("tools/list")["tools"] if t["name"] == TOOL)
        assert not meta["annotations"]["readOnlyHint"]
        assert not meta["inputSchema"]["additionalProperties"]
        initial_a = a.call("guided_workflow_get", {"id": CHAR})
        initial_b = b.call("guided_next_actions_get", {"id": CHAR})
        assert initial_a["meshSlotReturn"]["inbox"] == "production-model-inbox"
        assert initial_a["meshSlotReturn"]["relativePathExample"] == "production-model-inbox/model.glb"
        assert initial_a["meshSlotReturn"]["eligibleSlots"] == ["mesh-head", "mesh-body"]
        assert initial_a["meshSlotReturn"]["maxInputBytes"] == 192 * 1024 * 1024
        assert initial_a["meshSlotReturn"]["expectedSourceSha256s"] == q1["expectedSourceSha256s"]
        assert initial_b["meshSlotReturn"]["eligibleSlots"] == ["segmented-head", "segmented-body"]
        assert initial_b["meshSlotReturn"]["rejectedSlots"] == ["segmented-body"]
        assert "meshPairReturn" not in initial_b
        assert "meshSlotReturn" not in a.call("guided_workflow_get", {"id": DECOY})

        for req, message in [
            (a_request | {"expectedRevision": 18}, "revision changed"),
            (a_request | {"expectedSourceSha256s": ["1" * 64]}, "source binding changed"),
            (a_request | {"characterId": "character-ZZZZZZ"}, "Character not found"),
            (a_request | {"characterId": DECOY}, "active production stage"),
            (a_request | {"slot": "segmented-head"}, "active production stage"),
            (a_request | {"slot": "reference-head-front"}, "exact manual mesh slot"),
            (a_request | {"expectedSha256": "0" * 64}, "SHA-256 or size"),
            (a_request | {"expectedSha256": "wrong"}, "exact GLB SHA-256"),
            (a_request | {"unexpected": True}, "Unknown argument"),
        ]:
            send(a, req, message)
        send(b, a_request, "does not match this session")
        for path in [
            f"{alpha}/production-model-inbox/Head.glb", "Head.glb",
            "production-model-inbox/../Head.glb", "production-model-inbox/Inner/Head.glb",
            "production-model-inbox//Head.glb", "production-model-inbox/..\\Head.glb",
            "C:/production-model-inbox/Head.glb",
        ]:
            send(a, a_request | {"relativePath": path}, "Use a relative path")
        send(a, a_request | {"relativePath": "production-model-inbox/Not.glb.zip"}, "self-contained GLB")
        send(a, a_request | {"relativePath": "production-model-inbox/Missing.glb"}, "not a regular project-local copy")
        assert inventory(alpha) == start_a and inventory(beta) == start_b

        external = h2.with_name("External.glb")
        with_external_buffer(h2, external)
        changed = inventory(beta)
        send(b, command(q2, "segmented-head", external), "self-contained GLB")
        assert inventory(beta) == changed
        external.unlink()
        broken = h2.with_name("Broken.glb")
        broken.write_bytes(b"not a GLB at all")
        changed = inventory(beta)
        send(b, command(q2, "segmented-head", broken), "self-contained GLB")
        assert inventory(beta) == changed
        broken.unlink()
        if os.name == "posix":
            alias = h2.with_name("Alias.glb")
            for link in (os.symlink, os.link):
                link(h1, alias)
                changed = inventory(beta)
                send(b, b_request | {"relativePath": "production-model-inbox/Alias.glb"},
                     "not a regular project-local copy")
                assert inventory(beta) == changed
                alias.unlink()
        huge = h2.with_name("Large.glb")
        with huge.open("wb") as file:
            file.truncate(192 * 1024 * 1024 + 1)
        send(b, b_request | {"relativePath": "production-model-inbox/Large.glb"}, "exceeds 192 MiB")
        huge.unlink()
        assert inventory(beta) == start_b

        # A separate connected writer cannot use the same route revision twice.
        with Client(binary, beta) as second, ThreadPoolExecutor(2) as pool:
            calls = [pool.submit(c.rpc, "tools/call", {"name": TOOL, "arguments": b_request})
                     for c in (b, second)]
            raced = [f.result() for f in calls]
        assert sorted(x["isError"] for x in raced) == [False, True], raced
        response = json.loads(next(x for x in raced if not x["isError"])["content"][0]["text"])["data"]
        renewed = verify_response(response, b_request, b2, 20, "receive-segments")
        saved_beta = json.loads(i2.read_bytes())
        assert saved_beta["mesh_rejections"] == before_beta_route["mesh_rejections"]
        assert saved_beta["items"]["segmented-body"] == before_beta_route["items"]["segmented-body"] + [renewed]
        assert all(saved_beta["items"][k] == v for k, v in before_beta_route["items"].items()
                   if k != "segmented-body")
        assert "segmented-head" not in saved_beta["items"]
        assert b.call("guided_workflow_get", {"id": CHAR})["meshSlotReturn"]["eligibleSlots"] == ["segmented-head"]
        assert b.call("guided_workflow_get", {"id": CHAR})["meshSlotReturn"]["rejectedSlots"] == []
        allowed = {".characters.lock", f"characters/{CHAR}/.production.lock", f"characters/{CHAR}/production.json"}
        now = inventory(beta)
        assert {k for k in start_b.keys() | now.keys() if start_b.get(k) != now.get(k)} <= allowed
        send(b, b_request | {"expectedRevision": 20}, "already has a current model")
        assert inventory(beta) == now

        result = send(a, a_request)
        art = verify_response(result, a_request, h1, 20, "receive-mesh")
        assert art["triangles"] == 34861
        stored = i1.parent / "production-files" / (art["sha256"] + ".glb")
        assert digest(stored) == art["sha256"]
        route = a.call("guided_workflow_get", {"id": CHAR})
        assert route["fileVersions"]["mesh-head"] == [art]
        assert "mesh-body" not in route["fileVersions"]
        assert route["meshSlotReturn"]["eligibleSlots"] == ["mesh-body"]
        assert not route["meshPairReturn"]["bothSlotsEmpty"]
        now_a = inventory(alpha)
        assert {k for k in start_a.keys() | now_a.keys() if start_a.get(k) != now_a.get(k)} <= (
            allowed | {stored.relative_to(alpha).as_posix()}
        )
        send(a, a_request, "revision changed")
        send(a, command(q1 | {"expectedRevision": 20}, "mesh-head", b1), "already has a current model")
        assert inventory(alpha) == now_a

    with Client(binary, alpha) as a, Client(binary, beta) as b:
        aa = a.call("guided_workflow_get", {"id": CHAR})
        bb = b.call("guided_workflow_get", {"id": CHAR})
        assert aa["completed"] == 4 and aa["revision"] == 20
        assert aa["fileVersions"]["mesh-head"] == [art] and aa["next"]["missingSlots"] == ["mesh-body"]
        assert bb["completed"] == 6 and bb["revision"] == 20
        assert bb["fileVersions"]["segmented-body"][-1] == renewed
        assert bb["next"]["missingSlots"] == ["segmented-head"]
    print("QA-PASS one exact real GLB, active initial and segmented slots, explicit same-file replacement of rejected slot,"
          " two isolated projects, stale/occupied/traversal/external/limit refusal and writer race, restart without stage approval")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("fixture", type=Path)
    cli.add_argument("models", nargs=4, type=Path)
    cli.add_argument("--scratch", type=Path)
    args = cli.parse_args()
    with tempfile.TemporaryDirectory(prefix="native-single-mesh-", dir=args.scratch) as root:
        run(args.binary.resolve(strict=True), Path(root), args.fixture, *args.models)
