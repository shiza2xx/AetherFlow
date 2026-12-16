#!/usr/bin/env python3
"""Native texture handoff inspection: synthetic grouping, real local bytes."""
import argparse
import copy
import json
import os
from pathlib import Path
import shutil
import tempfile

from smoke_character_workbench_context_mcp import fixture
from smoke_guided_components_mcp import synthetic_receipts
from smoke_rig_handoff_mcp import CHAR, emit, inventory
from smoke_unity_draft_mcp import Client

TOOL = "guided_handoff_inspect"


def run(binary, character, index_path, temp):
    start = json.loads(index_path.read_bytes())
    aid, bid = "project-WbAlpha12345", "project-WbBeta123456"
    a, b = temp / "alpha", temp / "beta"
    state = {key: copy.deepcopy(start[key]) for key in ("format", "revision", "items", "source", "groups")}
    state.update(completed=8, floors={})
    state["items"] = {k: [v[-1]] for k, v in state["items"].items() if not k.startswith("texture-return-")}
    index = fixture(a, aid, character / "production-files", state)
    fixture(b, bid, character / "production-files", state)
    shutil.copytree(character / "references", index.parent / "references")
    files = index.parent / "production-files"
    _, _, _, part, part_file, raw_part, _, members, write_receipt = synthetic_receipts(state, files)
    expected = part["manifest"]["sha256"]
    head = part["groups"][0]
    assert head["id"] == "head"
    front, back = "texture-reference-0-front", "texture-reference-0-back"
    state["texture_approvals"] = {slot: {
        "version":0, "sha256":state["items"][slot][-1]["sha256"], "partition":expected, "group":"head"
    } for slot in (front, back)}
    emit(index, state)

    no_blender = temp / "no-blender"
    launched = temp / "launched"
    no_blender.write_text(f'#!/bin/sh\nprintf no > "{launched}"\nexit 2\n')
    no_blender.chmod(0o700)
    os.environ["AETHERFLOW_BLENDER"] = str(no_blender)

    def mutate_bytes(path, func):
        saved = path.read_bytes()
        path.write_bytes(bytes([saved[0] ^ 1]) + saved[1:])
        try:
            func()
        finally:
            path.write_bytes(saved)

    with Client(binary, a) as cli, Client(binary, b) as foreign:
        spec = next(t for t in cli.rpc("tools/list")["tools"] if t["name"] == TOOL)
        assert spec["annotations"] == dict(readOnlyHint=True, destructiveHint=False,
                                           openWorldHint=False, idempotentHint=True)
        desc = cli.call("guided_workflow_get", {"id": CHAR})["textureHandoffInspection"]
        assert desc == dict(tool=TOOL, prepareTool="guided_handoff_prepare", byteVerification="notChecked",
            groupKeys=[g["id"] for g in part["groups"]],
            commonArguments=dict(projectId=aid, id=CHAR, expectedRevision=state["revision"], expectedPartitionSha256=expected))
        args = desc["commonArguments"] | {"group": "head"}

        def call(changes=None, fail=None):
            before = inventory(a)
            out = cli.call(TOOL, args | (changes or {}), fail=fail)
            assert inventory(a) == before and str(a) not in json.dumps(out)
            return out

        good = call()
        assert good["inputsReady"] and not good["blockers"] and good["deliveryVerification"] == "notChecked"
        assert good["group"] == "head" and good["currentStepKey"] == "texture-references"
        assert [row["role"] for row in good["files"]] == ["group-model", "front-paint", "back-paint"]
        for row, artifact in zip(good["files"], [head["model"], state["items"][front][0], state["items"][back][0]]):
            assert row["artifact"] == dict(sha256=artifact["sha256"], format=artifact["extension"], bytes=artifact["bytes"])
            assert row["byteVerification"] == "sha256Matched"
        assert [row["reviewStatus"] for row in good["files"]] == ["registered", "accepted", "accepted"]
        assert not call({"group": part["groups"][1]["id"]})["inputsReady"], "sibling group was approved"
        assert not (index.parent / "texture-handoffs").exists(), "read-only MCP prepared a package"

        empty = good["localPackage"]
        assert empty["status"] == "missing" and len(empty["lineage"]) == 64
        package_parent = index.parent / "texture-handoffs"
        package = package_parent / f"head-{empty['lineage']}"
        package.mkdir(parents=True)
        for name, artifact in zip(["head.fbx", "front-paint-reference." + state["items"][front][0]["extension"],
                            "back-paint-reference." + state["items"][back][0]["extension"]],
                           [head["model"], state["items"][front][0], state["items"][back][0]]):
            shutil.copyfile(files / f"{artifact['sha256']}.{artifact['extension']}", package / name)
        verified = call()
        assert verified["inputsReady"] and verified["localPackage"] == empty | {"status":"verified"}
        assert verified["deliveryVerification"] == "notChecked"
        model_copy = package / "head.fbx"
        untouched = model_copy.read_bytes()
        model_copy.write_bytes(bytes([untouched[0] ^ 1]) + untouched[1:])
        assert call()["localPackage"]["status"] == "unverified"
        model_copy.unlink()
        model_copy.symlink_to(files / f"{head['model']['sha256']}.fbx")
        assert call()["localPackage"]["status"] == "unverified"
        model_copy.unlink()
        model_copy.write_bytes(untouched)
        saved_package = temp / "detached-package"
        package.rename(saved_package)
        package.symlink_to(saved_package, target_is_directory=True)
        assert call()["localPackage"]["status"] == "unverified"
        package.unlink()
        saved_package.rename(package)
        extra = package / "extra"
        extra.write_text("extra file")
        assert call()["localPackage"]["status"] == "unverified"
        extra.unlink()
        revised = copy.deepcopy(state)
        revised["revision"] += 1
        alternate = state["items"]["texture-reference-1-back"][0]
        revised["items"][back].append(alternate)
        revised["texture_approvals"][back].update(version=1, sha256=alternate["sha256"])
        emit(index, revised)
        call(fail="revision changed")
        fresh = call({"expectedRevision": revised["revision"]})
        assert fresh["inputsReady"] and fresh["localPackage"]["status"] == "missing"
        assert fresh["localPackage"]["lineage"] != empty["lineage"] and model_copy.read_bytes() == untouched
        emit(index, state)

        def check_not_ready(code, role, artifact=None):
            got = call()
            assert not got["inputsReady"] and got["deliveryVerification"] == "notChecked"
            assert got["localPackage"] == {"status":"notChecked"}
            assert any(x["role"] == role and x["code"] == code for x in got["blockers"]), got
            entry = next((row for row in got["files"] if row["role"] == role), None)
            if entry:
                assert entry["artifact"] == artifact

        variants = [
            ("pending", lambda x: None, good["files"][2]["artifact"]),
            ("rejected", lambda x: x.update(texture_rejections={back: {"0":x["items"][back][0]["sha256"]}}), None),
            ("missing", lambda x: x["items"].pop(back), None),
        ]
        for kind, mutate, artifact in variants:
            change = copy.deepcopy(state)
            change["texture_approvals"].pop(back)
            mutate(change)
            emit(index, change)
            check_not_ready(kind, "back-paint", artifact)
        emit(index, state)
        back_row = state["items"][back][0]
        mutate_bytes(files / f"{back_row['sha256']}.{back_row['extension']}",
                     lambda: check_not_ready("unverified", "back-paint"))
        mutate_bytes(files / f"{head['model']['sha256']}.fbx",
                     lambda: check_not_ready("unverified", "group-model"))
        mutate_bytes(index.parent / "references" / f"{state['source'][0]}.png",
                     lambda: check_not_ready("unverified", "context"))
        mutate_bytes(part_file, lambda: call(fail="component partition failed its SHA-256"))

        bad = copy.deepcopy(state)
        bad["texture_approvals"][front]["group"] = "hair"
        emit(index, bad)
        call(fail="Cannot read the saved production index")
        bad = copy.deepcopy(state)
        wrong = raw_part | {"groups": [members[0] | {"modelHash": "a"*64}] + members[1:]}
        run = bad["groups"]["runs"][bad["groups"]["run_current"]]
        run["manifest"], _ = write_receipt(run["manifest"], wrong)
        replacement = run["manifest"]["sha256"]
        for r in bad["texture_approvals"].values():
            r["partition"] = replacement
        emit(index, bad)
        call({"expectedPartitionSha256": replacement}, fail="does not match its partition")
        emit(index, state)

        foreign.call(TOOL, args, fail="project does not match")
        call({"expectedRevision": state["revision"] - 1}, fail="revision changed")
        call({"expectedPartitionSha256": "c"*64}, fail="partition changed")
        call({"group": "not_a_group"}, fail="exact group")
        call({"path": str(a / "elsewhere")}, fail="Unknown argument")
        phase = copy.deepcopy(state)
        phase["completed"] = 7
        phase["items"] = {k: v for k, v in phase["items"].items() if not k.startswith("texture-reference-")}
        phase.pop("texture_approvals")
        emit(index, phase)
        call(fail="requires the active Prepare texture references stage")
        emit(index, state)

    with Client(binary, a) as restarted:
        assert restarted.call(TOOL, args) == verified
    assert not launched.exists() and list(package_parent.iterdir()) == [package]
    print("PASS: native texture input readiness plus current local package verification, stale lineage, "
          "foreign and tampered evidence, symlinks, extra files and restart; no writes or Blender from MCP.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "character_fixture", "route_fixture"):
        p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
    args = p.parse_args()
    with tempfile.TemporaryDirectory() as td:
        run(args.binary, args.character_fixture, args.route_fixture, Path(td))
