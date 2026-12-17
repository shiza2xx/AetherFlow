#!/usr/bin/env python3
"""Checkpoint/retry tests over native MCP using saved phase-13 fixtures; no Blender."""
import argparse
import copy
import json
import os
from pathlib import Path
import tempfile

from smoke_character_workbench_context_mcp import fixture
from smoke_rig_handoff_mcp import CHAR, DECOY, emit, inventory, sha
from smoke_unity_draft_mcp import Client

TOOL = "model_workbench_begin_correction"


def run(binary, objects, original, accepted, temp):
    alpha, beta = temp / "alpha", temp / "beta"
    aid, bid = "project-WbAlpha12345", "project-WbBeta123456"
    index = fixture(alpha, aid, objects, original)
    fixture(beta, bid, objects, original)
    route_bytes = index.read_bytes()
    rig = original["rig"]["returned"]
    model = rig["versions"][rig["current"]]["model"]
    model_path = index.parent / "production-files" / (model["sha256"] + ".blend")
    original_bytes = model_path.read_bytes()
    corr = accepted["polish"]["corrections"]
    rectified = corr["versions"][corr["current"]]
    scoped = dict(projectId=aid, id=CHAR, expectedRevision=original["revision"],
                  artifactId=model["sha256"], expectedSourceHash=model["sha256"],
                  purpose="textures", note="Clean the marks on the head.",
                  targetObjects=["Atelier_hair", "Atelier_head"])
    storage = index.parent / "workbench-corrections"
    # Fails the test if any attempted Blender launch occurs.
    sentinel = temp / "invoked"
    stub = temp / "never-blender"
    stub.write_text(f'#!/bin/sh\nprintf called > "{sentinel}"\nexit 90\n')
    stub.chmod(0o700)
    os.environ["AETHERFLOW_BLENDER"] = str(stub)

    with Client(binary, alpha) as c, Client(binary, beta) as d:
        tools = c.rpc("tools/list")["tools"]
        tool = next(t for t in tools if t["name"] == TOOL)
        assert not tool["annotations"]["readOnlyHint"]
        assert tool["inputSchema"]["properties"]["purpose"]["enum"] == ["textures"]
        assert any(t["name"] == "model_workbench_submit_correction" for t in tools)
        assert not any(t["name"] == "model_workbench_review" for t in tools)
        for args, issue in [
            (scoped | {"projectId": bid}, "project does not match"),
            (scoped | {"id": "character-ZZZZZZ"}, "Character not found"),
            (scoped | {"id": DECOY, "expectedRevision": 0}, "Choose the active"),
            (scoped | {"expectedRevision": scoped["expectedRevision"] + 1}, "revision changed"),
            (scoped | {"artifactId": "a" * 64}, "must match"),
            (scoped | {"artifactId": "a" * 64, "expectedSourceHash": "a" * 64}, "Choose the active"),
            (scoped | {"purpose": "weights"}, "textures only"),
            (scoped | {"note": " "}, "correction note"),
            (scoped | {"targetObjects": []}, "exact mesh target"),
            (scoped | {"targetObjects": ["Atelier_head", "Atelier_head"]}, "unique"),
            (scoped | {"targetObjects": ["BoneA"]}, "unambiguous mesh"),
            (scoped | {"targetObjects": ["Unrelated name"]}, "unambiguous mesh"),
            (scoped | {"path": "/tmp/unrelated.blend"}, "Unknown argument"),
            (scoped | {"operationId": "a" * 64}, "Unknown argument"),
        ]:
            c.call(TOOL, args, fail=issue)
            assert not storage.exists() and index.read_bytes() == route_bytes
        d.call(TOOL, scoped, fail="project does not match")
        assert not (beta / "characters" / CHAR / "workbench-corrections").exists()
        first = c.call(TOOL, scoped)
        assert first["status"] == "editing" and not first["idempotent"]
        assert first["sourceHash"] == first["checkpoint"]["sha256"] == model["sha256"]
        assert not first["submitted"] and not first["reviewApproved"] and not first["workingCopy"]["edited"]
        copy_path = alpha / first["workingCopy"]["relativePath"]
        source_path = alpha / first["checkpoint"]["relativePath"]
        assert source_path.parent == copy_path.parent == storage / first["operationId"]
        assert source_path.read_bytes() == copy_path.read_bytes() == original_bytes
        assert len({source_path.stat().st_ino, copy_path.stat().st_ino, model_path.stat().st_ino}) == 3
        assert index.read_bytes() == route_bytes

    with Client(binary, alpha) as c:
        edited = original_bytes + b"EDITED FIXTURE COPY"
        copy_path.write_bytes(edited)
        replay = c.call(TOOL, scoped | {"targetObjects": list(reversed(scoped["targetObjects"]))})
        assert replay["operationId"] == first["operationId"] and replay["idempotent"] and replay["workingCopy"]["edited"]
        assert copy_path.read_bytes() == edited and model_path.read_bytes() == source_path.read_bytes() == original_bytes
        assert len(list(storage.iterdir())) == 1 and index.read_bytes() == route_bytes

        receipt = copy_path.parent / "operation.json"
        raw = receipt.read_bytes()
        wrong = json.loads(raw)
        wrong["operationId"] = "a" * 64
        emit(receipt, wrong)
        baseline = inventory(alpha)
        c.call(TOOL, scoped, fail="no longer matches the exact request")
        assert inventory(alpha) == baseline
        receipt.write_bytes(raw)

        source_path.write_bytes(b"x" * len(original_bytes))
        c.call(TOOL, scoped, fail="checkpoint no longer matches")
        source_path.write_bytes(original_bytes)
        copy_path.unlink()
        copy_path.symlink_to(model_path)
        c.call(TOOL, scoped, fail="Cannot open an exact managed Workbench operation file")
        copy_path.unlink()
        copy_path.write_bytes(edited)

        pending = copy.deepcopy(original)
        pending["revision"] = accepted["revision"] + 1
        pending.setdefault("polish", dict(scan=None, versions=[], current=None))["corrections"] = dict(
            versions=[dict(rectified, accepted=False)], pending=0, current=None)
        emit(index, pending)
        c.call(TOOL, scoped | {"expectedRevision": pending["revision"]}, fail="Review the pending")
        emit(index, accepted)
        c.call(TOOL, scoped, fail="revision changed")
        new_scope = scoped | {"expectedRevision": accepted["revision"]}
        c.call(TOOL, new_scope, fail="Choose the active")
        model2 = rectified["model"]["sha256"]
        advanced = c.call(TOOL, new_scope | {"artifactId": model2, "expectedSourceHash": model2})
        assert advanced["operationId"] != first["operationId"] and not advanced["idempotent"]
        assert sha((alpha / advanced["workingCopy"]["relativePath"]).read_bytes()) == model2
        assert json.loads(index.read_bytes()) == accepted
        assert copy_path.read_bytes() == edited
        assert model_path.read_bytes() == original_bytes and not sentinel.exists()
    print("PASS: real native MCP checkpoint/copy, exact mesh scope, restart/retry preserves edits, "
          "foreign/stale/unauthorized inputs and corrupt operation rejected. No source write, stage change or Blender run.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("character_fixture", type=Path)
    cli.add_argument("before_index", type=Path)
    cli.add_argument("accepted_index", type=Path)
    args = cli.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        run(args.binary.resolve(strict=True), args.character_fixture / "production-files",
            json.loads(args.before_index.read_bytes()), json.loads(args.accepted_index.read_bytes()), Path(tmp))
