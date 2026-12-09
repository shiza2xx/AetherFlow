#!/usr/bin/env python3
"""Exercise early handoff input inspection on native saved routes over stdio."""
import argparse
import copy
import json
from pathlib import Path
import tempfile

from smoke_character_workbench_context_mcp import fixture
from smoke_rig_handoff_mcp import CHAR, emit, inventory
from smoke_unity_draft_mcp import Client

TOOL = "guided_handoff_inspect"


def run(binary, character, index_path, temp):
    source = json.loads(index_path.read_bytes())
    aid, bid = "project-WbAlpha12345", "project-WbBeta123456"
    a, b = temp / "alpha", temp / "beta"
    views = [
        f"{kind}-{part}-{face}"
        for part in ("head", "body") for face in ("front", "back", "left", "right")
        for kind in ("reference", "depth")
    ]
    meshes = ["mesh-head", "mesh-body"]
    state = {k: source[k] for k in ("format", "source", "revision")}
    state.update(completed=3, floors={}, items={s: source["items"][s] for s in views})
    seg = copy.deepcopy(state)
    seg.update(completed=5, revision=state["revision"] + 1)
    seg["items"].update({s: source["items"][s] for s in meshes})
    index = fixture(a, aid, character / "production-files", state)
    fixture(b, bid, character / "production-files", state)
    library = index.parent / "production-files"

    def path(item):
        return library / (item["sha256"] + "." + item["extension"])

    with Client(binary, a) as c, Client(binary, b) as foreign:
        schema = next(x for x in c.rpc("tools/list")["tools"] if x["name"] == TOOL)["inputSchema"]
        assert set(schema["required"]) == {"projectId", "id", "expectedRevision"}
        args = dict(projectId=aid, id=CHAR, expectedRevision=state["revision"])

        def call(extra=None, fail=None):
            before = inventory(a)
            out = c.call(TOOL, args | (extra or {}), fail=fail)
            assert inventory(a) == before
            assert str(a) not in json.dumps(out)
            return out

        def ready(stage, slots, key):
            desc = c.call("guided_workflow_get", {"id": CHAR})["earlyHandoffInspection"]
            assert desc == dict(tool=TOOL, arguments=args, byteVerification="notChecked", requiredSlots=slots)
            got = call()
            assert got["inputsReady"] and not got["blockers"]
            assert got["currentStepKey"] == key
            assert got["deliveryVerification"] == "notChecked"
            assert got["localPackage"] == {"status": "notChecked"}
            assert [r["slot"] for r in got["files"]] == slots
            for row, slot in zip(got["files"], slots):
                art = stage["items"][slot][-1]
                assert row == dict(role=slot, slot=slot, byteVerification="sha256Matched",
                                   artifact=dict(sha256=art["sha256"], bytes=art["bytes"], format=art["extension"]))
            return got

        def not_ready(slot, code):
            got = call()
            assert not got["inputsReady"]
            assert got["deliveryVerification"] == "notChecked"
            assert any(r["slot"] == slot and r["code"] == code for r in got["blockers"])
            assert next(r for r in got["files"] if r["slot"] == slot)["artifact"] is None

        ready(state, views, "generate-mesh")
        foreign.call(TOOL, args, fail="project does not match")
        call({"path": str(temp)}, fail="Unknown argument")
        call({"group": "head"}, fail="Do not supply a texture group")
        call({"id": "character-ZZZZZZ"}, fail="Character not found")
        depth_slot = "depth-body-right"
        fp = path(state["items"][depth_slot][-1])
        old = fp.read_bytes()
        fp.unlink()
        not_ready(depth_slot, "missing")
        fp.write_bytes(bytes([old[0] ^ 1]) + old[1:])
        not_ready(depth_slot, "unverified")
        fp.write_bytes(old)
        emit(index, seg)
        call(fail="revision changed")
        args["expectedRevision"] += 1
        good = ready(seg, meshes, "segment-mesh")
        # A registered segmented return is never a substitute for an original.
        only_segmented = copy.deepcopy(seg)
        only_segmented["items"]["segmented-body"] = source["items"]["segmented-body"]
        only_segmented["items"].pop("mesh-body")
        emit(index, only_segmented)
        call(fail="Cannot read the saved production index")
        refuse_fallback = copy.deepcopy(seg)
        refuse_fallback["items"]["segmented-body"] = source["items"]["segmented-body"]
        emit(index, refuse_fallback)
        src = path(seg["items"]["mesh-body"][-1])
        candidate = path(source["items"]["segmented-body"][-1])
        assert src != candidate and candidate.is_file()
        saved = src.read_bytes()
        src.unlink()
        not_ready("mesh-body", "missing")
        src.symlink_to(candidate)
        not_ready("mesh-body", "unverified")
        src.unlink()
        src.write_bytes(saved)
        emit(index, seg)
    with Client(binary, a) as restarted:
        assert restarted.call(TOOL, args) == good
    print("PASS: real stdio early handoff inputs, 16 views and 2 original meshes; missing, corrupt and "
          "segmented fallback refused; no export or write.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "character_fixture", "route_fixture"):
        p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
    args = p.parse_args()
    with tempfile.TemporaryDirectory() as td:
        run(args.binary, args.character_fixture, args.route_fixture, Path(td))
