#!/usr/bin/env python3
"""Native component listing over stdio, through real hashing and routing.

Uses native character source artifacts and synthetic inventory/partition
receipts. Does not launch Blender or run a live character build.
"""
import argparse
import copy
import json
import os
from pathlib import Path
import tempfile

from smoke_character_workbench_context_mcp import fixture
from smoke_rig_handoff_mcp import CHAR, DECOY, emit, inventory, sha
from smoke_unity_draft_mcp import Client

TOOL = "guided_components_list"


def synthetic_receipts(state, files):
    """Construct synthetic records matching the native managed receipt format."""
    groups = state["groups"]
    inv = groups["inventory"][groups["inventory_current"]]
    partition = groups["runs"][groups["run_current"]]

    def write_receipt(old, value):
        payload = json.dumps(value, ensure_ascii=False).encode()
        new = old | {"sha256": sha(payload), "bytes": len(payload)}
        fp = files / f"{new['sha256']}.json"
        fp.write_bytes(payload)
        return new, fp

    components, members = [], []
    for i, group in enumerate(partition["groups"]):
        s = group["source"]
        component_ids = []
        for j in range(group["components"]):
            cid = f"{len(components) + 1:024x}"
            component_ids.append(cid)
            components.append(dict(componentId=cid, source=s, sourceHash=inv["sources"][s == "body"],
                 object=f"Mésh.{i}.{j}", vertexCount=5, faceCount=3,
                 bounds=dict(min=[-1.0, 0.0, -2.0], max=[2.0, 1.0, 2.0]),
                 materials=["stone", None] + [f"M{m}" for m in range(34)],
                 vertexIndices=[0, 3, 7, 8, 9], faceIndices=[0, 1, 2],
                 meshObject=f"{s}_{cid}", matrixWorld=[[1, 0, 0, 0]] * 4))
        members.append(dict(id=group["id"], name=group["name"], source=s, componentIds=component_ids,
                     surfaceSignature="c"*64, preservation=dict(worldSurfacePreserved=True),
                     modelHash=group["model"]["sha256"], frontHash=group["front"]["sha256"],
                     backHash=group["back"]["sha256"]))
    assert len(components) == inv["count"] >= 4
    sources = dict(zip(("head", "body"), inv["sources"], strict=True))
    fmt = dict(format=1, autoexec="disabled", blenderVersion="5.3.0", sourceHashes=sources)
    inv_raw = fmt | dict(inventory=components, modelHash=inv["model"]["sha256"])
    inv["report"], inv_file = write_receipt(inv["report"], inv_raw)
    part_raw = fmt | dict(groups=members, inventoryHash=inv["report"]["sha256"],
              baselineHash=partition["baseline"]["sha256"],
              overviewHashes=[x["sha256"] for x in partition["overview"]])
    partition["manifest"], part_file = write_receipt(partition["manifest"], part_raw)
    return inv, inv_file, inv_raw, partition, part_file, part_raw, components, members, write_receipt


def run(binary, character, index_path, temp):
    start = json.loads(index_path.read_bytes())
    aid, bid = "project-WbAlpha12345", "project-WbBeta123456"
    a, b = temp / "alpha", temp / "beta"
    state = {key: copy.deepcopy(start[key]) for key in ("format", "revision", "items", "source", "groups")}
    state["completed"] = 7
    state["floors"] = {}
    state["items"] = {k: v for k, v in state["items"].items() if not k.startswith("texture-")}
    index = fixture(a, aid, character / "production-files", state)
    fixture(b, bid, character / "production-files", state)
    files = index.parent / "production-files"
    blank = state | {"groups": dict(inventory=[], runs=[], inventory_current=None, run_current=None)}
    groups = state["groups"]
    inv, inv_file, _, partition, part_file, part_raw, components, members, write_receipt = synthetic_receipts(state, files)
    just_inventory = copy.deepcopy(state)
    just_inventory["groups"].update(runs=[], run_current=None)
    partitioned = copy.deepcopy(state)
    partitioned.update(completed=8, revision=state["revision"] + 1)
    no_blender = temp / "no-blender"
    launched = temp / "launched"
    no_blender.write_text(f'#!/bin/sh\nprintf no > "{launched}"\nexit 2\n')
    no_blender.chmod(0o700)
    os.environ["AETHERFLOW_BLENDER"] = str(no_blender)
    emit(index, blank)

    with Client(binary, a) as cli, Client(binary, b) as foreign:
        spec = next(t for t in cli.rpc("tools/list")["tools"] if t["name"] == TOOL)
        assert spec["annotations"] == dict(readOnlyHint=True, destructiveHint=False,
                                           openWorldHint=False, idempotentHint=True)
        assert spec["inputSchema"]["additionalProperties"] is False
        args = dict(projectId=aid, id=CHAR, expectedRevision=state["revision"])

        def call(changes=None, fail=None):
            before = inventory(a)
            out = cli.call(TOOL, args | (changes or {}), fail=fail)
            assert inventory(a) == before
            assert str(a) not in json.dumps(out)
            return out

        zero = call()
        assert zero["total"] == 0 and zero["inventorySha256"] is None
        assert zero["groups"] == [] and zero["nextOffset"] is None
        assert [p["source"] for p in zero["sources"]] == ["head", "body"]
        assert all(p["byteVerification"] == "sha256Matched" for p in zero["sources"])
        emit(index, just_inventory)
        disclosure = cli.call("guided_workflow_get", {"id": CHAR})["componentInventory"]
        assert disclosure == dict(tool=TOOL, arguments=args, recordedCount=len(components),
                                  byteVerification="notChecked")
        before = call({"limit": 2})
        assert before["inventorySha256"] == inv["report"]["sha256"]
        assert before["partitionSha256"] is None and before["groups"] == []
        assert before["nextOffset"] == 2 and before["total"] == len(components)
        assert all(c["group"] is None for c in before["components"])
        emit(index, partitioned)
        call(fail="revision changed")
        args["expectedRevision"] += 1
        first = call({"limit": 2})
        assert first["currentStepKey"] == "texture-references"
        assert first["partitionSha256"] == partition["manifest"]["sha256"]
        assert {g["key"] for g in first["groups"]} == {g["id"] for g in members}
        remaining = call({"offset": first["nextOffset"]})
        assert remaining["nextOffset"] is None and first["total"] == remaining["total"]
        returned = first["components"] + remaining["components"]
        assert [c["componentId"] for c in returned] == [c["componentId"] for c in components]
        assert all(set(c) == {"componentId", "source", "object", "vertexCount", "faceCount",
                               "bounds", "materials", "materialCount", "group", "groupName"} for c in returned)
        assert returned[0]["bounds"] == components[0]["bounds"] and returned[0]["vertexCount"] == 5
        assert len(returned[0]["materials"]) == 32 and returned[0]["materialCount"] == 36
        assert call({"query": "MÉSH"})["total"] == len(components)
        assert call({"query": members[0]["name"].upper(), "group": members[0]["id"]})["components"] == [
            p for p in returned if p["group"] == members[0]["id"]]
        assert all(c["source"] == "body" for c in call({"source": "body"})["components"])
        assert call({"offset": 9999})["nextOffset"] is None
        foreign.call(TOOL, args, fail="project does not match")
        for changes, error in [
            ({"id": "character-ZZZZZZ"}, "Character not found"),
            ({"id": DECOY}, "revision changed"),
            ({"group": "../wrong"}, "group key"),
            ({"limit": 101}, "limit 1"),
            ({"offset": 10001}, "offset"),
            ({"query": "x"*161}, "at most 160"),
            ({"path": "unrelated"}, "Unknown argument"),
        ]:
            call(changes, fail=error)
        for fp, label in [(inv_file, "component inventory"), (part_file, "component partition"),
                          (files / f"{inv['sources'][0]}.glb", "segmented source GLB")]:
            original = fp.read_bytes()
            fp.write_bytes(bytes([original[0] ^ 1]) + original[1:])
            call(fail=f"{label} failed its SHA-256")
            fp.write_bytes(original)
        # Matching file hashes are necessary but do not substitute for lineage.
        for value, error in [
            (part_raw | {"inventoryHash": "d"*64}, "does not match the active inventory"),
            (part_raw | {"sourceHashes": {"head": inv["sources"][1], "body": inv["sources"][0]}},
             "does not match the active inventory"),
            (part_raw | {"groups": [members[0] | {"componentIds": [members[-1]["componentIds"][0]] * len(members[0]["componentIds"])}] + members[1:]},
             "duplicated, unknown or from a different source"),
        ]:
            tampered = copy.deepcopy(partitioned)
            saved = tampered["groups"]["runs"][groups["run_current"]]
            saved["manifest"], _ = write_receipt(saved["manifest"], value)
            emit(index, tampered)
            call(fail=error)
        emit(index, partitioned)

    with Client(binary, a) as restarted:
        assert restarted.call(TOOL, args)["components"] == returned
    assert not launched.exists()
    print("PASS: native component stdio, before/after groups, filters, pagination, restart, "
          "tampered and foreign evidence refused; no writes or Blender.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "character_fixture", "route_fixture"):
        parser.add_argument(name, type=lambda p: Path(p).resolve(strict=True))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        run(args.binary, args.character_fixture, args.route_fixture, Path(tmp))
