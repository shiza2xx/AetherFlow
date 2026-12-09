#!/usr/bin/env python3
"""Read synthetic saved Texture repair reports over the native MCP transport."""
import argparse
import copy
import json
import os
from pathlib import Path
import tempfile

from smoke_character_workbench_context_mcp import fixture
from smoke_rig_handoff_mcp import CHAR, emit, inventory, sha
from smoke_unity_draft_mcp import Client

TOOL = "guided_material_audit"


def run(binary, character, initial, kept, temp):
    aid, bid = "project-WbAlpha12345", "project-WbBeta123456"
    a, b = temp / "alpha", temp / "beta"
    index = fixture(a, aid, character / "production-files", initial)
    fixture(b, bid, character / "production-files", initial)
    files = index.parent / "production-files"

    def path(artifact):
        return files / (artifact["sha256"] + "." + artifact["extension"])

    def write(old, payload):
        saved = old | {"sha256": sha(payload), "bytes": len(payload)}
        path(saved).write_bytes(payload)
        return saved

    def change_report(entry, changes):
        result = copy.deepcopy(entry)
        proof = json.loads(path(entry["report"]).read_bytes())
        result["report"] = write(entry["report"], json.dumps(proof | changes).encode())
        return result

    returned = initial["rig"]["returned"]
    first = returned["versions"][returned["current"]]["model"]["sha256"]
    p = kept["polish"]
    exact = p["versions"][p["current"]]
    corrected = exact["model"]["sha256"]
    target = dict(material="Body", channel="normal", node="Normal Image", index=2, width=128,
                  height=128, colorSpace="Non-Color", payloadSha256="a"*64)
    scanned = copy.deepcopy(initial)
    scanned["revision"] += 1
    scanned["polish"] = dict(versions=[], current=None, scan=dict(source=first, targets=[target]))
    png = kept["items"]["reference-head-front"][-1]
    assert png["extension"] == "png"
    replacement = copy.deepcopy(exact)
    replacement["target"] = target
    replacement["png"] = png
    replacement["model"] = write(exact["model"], path(exact["model"]).read_bytes() + b" FIXTURE_EDIT")
    replacement = change_report(replacement, dict(
        outputHash=replacement["model"]["sha256"], choice="replaced", selected=target,
        mapSha256=png["sha256"]))
    replaced = copy.deepcopy(kept)
    replaced["revision"] += 1
    replaced["polish"]["versions"].append(replacement)
    replaced["polish"]["current"] = len(p["versions"])
    new_src = replacement["model"]["sha256"]

    deeper = copy.deepcopy(replaced)
    deeper["revision"] += 1
    second = copy.deepcopy(replacement)
    second["parent"] = new_src
    second["model"] = write(replacement["model"], path(replacement["model"]).read_bytes() + b" FIXTURE_EDIT_2")
    second = change_report(second, dict(sourceHash=new_src, outputHash=second["model"]["sha256"]))
    deeper["polish"]["versions"].append(second)
    deeper["polish"]["current"] += 1

    engine = temp / "never-blender"
    called = temp / "engine-called"
    engine.write_text(f'#!/bin/sh\nprintf called > "{called}"\nexit 90\n')
    engine.chmod(0o700)
    os.environ["AETHERFLOW_BLENDER"] = str(engine)
    with Client(binary, a) as c, Client(binary, b) as foreign:
        spec = next(t for t in c.rpc("tools/list")["tools"] if t["name"] == TOOL)
        assert spec["annotations"]["readOnlyHint"] and spec["annotations"]["idempotentHint"]

        def args(rev, artifact):
            return dict(projectId=aid, id=CHAR, expectedRevision=rev, artifactId=artifact)

        def get(stage, digest, failure=None, extra=None):
            received = args(stage["revision"], digest)
            before = inventory(a)
            out = c.call(TOOL, received | (extra or {}), fail=failure)
            assert inventory(a) == before
            if out is not None:
                assert out["sourceByteVerification"] == "sha256Matched"
                assert not out["legacyPreviewAuditCovered"] and not out["liveAuditPerformed"]
                assert out["artifactId"] == digest
                assert str(a) not in json.dumps(out)
            return out

        assert c.call("guided_workflow_get", {"id": CHAR})["materialAuditEvidence"] == dict(
            tool=TOOL, byteVerification="notChecked", arguments=args(initial["revision"], first))
        empty = get(initial, first)
        assert empty["scan"] is empty["audit"] is None
        foreign.call(TOOL, args(initial["revision"], first), fail="project does not match")
        get(initial, first, "Unknown argument", {"path": "/tmp/foreign"})
        emit(index, scanned)
        get(initial, first, "revision changed")
        got = get(scanned, first)
        assert got["scannedChannels"] == ["base-color", "normal"]
        assert got["scan"] == dict(status="recordedSlots", sourceSha256=first, targets=[target])
        assert got["audit"] is None
        emit(index, kept)
        get(kept, first, "Choose the active Texture repair BLEND")
        audit = get(kept, corrected)["audit"]
        assert audit["decision"] == "keep" and audit["status"] == "verifiedSavedReport"
        assert audit["auditSha256"] == exact["report"]["sha256"]
        assert audit["inputSha256"] == audit["outputSha256"] == corrected
        assert audit["checks"]["packedPbrVerified"] and not audit["checks"]["deformationQualityVerified"]
        corrupt = path(exact["report"])
        original = corrupt.read_bytes()
        corrupt.write_bytes(bytes([original[0] ^ 1]) + original[1:])
        get(kept, corrected, "texture audit failed its SHA-256")
        corrupt.write_bytes(original)
        for changes in ({"inputRigAuditSha256": "b"*64}, {"acceptedWorkbenchSha256":None},
                        {"previewHash":"c"*64}, {"packedPbrVerified":False}):
            bad = copy.deepcopy(kept)
            bad["polish"]["versions"][p["current"]] = change_report(exact, changes)
            emit(index, bad)
            get(kept, corrected, "does not match the current model")
        emit(index, replaced)
        get(replaced, corrected, "Choose the active Texture repair BLEND")
        repaired = get(replaced, new_src)
        assert repaired["audit"]["inputSha256"] == corrected
        assert repaired["audit"]["replacement"] == dict(material="Body", channel="normal", pngSha256=png["sha256"])
        bad = copy.deepcopy(replaced)
        bad["polish"]["versions"][-1] = change_report(replacement, {"mapSha256":"b"*64})
        emit(index, bad)
        get(replaced, new_src, "does not match the current model")
        emit(index, replaced)
        original = path(replacement["model"]).read_bytes()
        path(replacement["model"]).write_bytes(original+b"x")
        get(replaced, new_src, "active Texture repair BLEND failed its SHA-256")
        path(replacement["model"]).write_bytes(original)
        emit(index, deeper)
        latest = get(deeper, second["model"]["sha256"])
        assert latest["audit"]["inputSha256"] == new_src
        predecessor = path(replacement["report"])
        older_bytes = predecessor.read_bytes()
        predecessor.unlink()
        get(deeper, second["model"]["sha256"], "Cannot open the registered")
        predecessor.write_bytes(older_bytes)
        emit(index, replaced)
    with Client(binary, a) as c:
        assert c.call(TOOL, args(replaced["revision"], new_src)) == repaired
    assert not called.exists()
    print("PASS: native saved material evidence via stdio: no data, scan, keep, replacement, "
          "revision/owner/hash mismatch, tampered report/lineage, restart; no writes or Blender.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "character_fixture", "initial_route", "kept_route"):
        p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
    args = p.parse_args()
    with tempfile.TemporaryDirectory() as td:
        run(args.binary, args.character_fixture, json.loads(args.initial_route.read_bytes()),
             json.loads(args.kept_route.read_bytes()), Path(td))
