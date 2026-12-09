#!/usr/bin/env python3
"""Verify saved preview identity over native MCP, using synthetic saved evidence."""
import argparse
import copy
import json
import os
from pathlib import Path
import struct
import tempfile

from smoke_character_workbench_context_mcp import fixture
from smoke_rig_handoff_mcp import CHAR, DECOY, emit, inventory, sha
from smoke_unity_draft_mcp import Client

TOOL = "guided_asset_preview_status"


def run(binary, objects, initial, kept, temp):
    aid, bid = "project-WbAlpha12345", "project-WbBeta123456"
    a, b = temp / "alpha", temp / "beta"
    index = fixture(a, aid, objects, initial)
    fixture(b, bid, objects, initial)
    files = index.parent / "production-files"

    def path(obj):
        return files / (obj["sha256"] + "." + obj["extension"])

    def save(obj, data):
        out = obj | {"sha256": sha(data), "bytes": len(data)}
        path(out).write_bytes(data)
        return out

    def report(record, changes):
        return save(record, json.dumps(json.loads(path(record).read_bytes()) | changes).encode())

    def distinct_preview(obj, tag):
        data = path(obj).read_bytes()
        magic, version, size, chunk_size, chunk_type = struct.unpack_from("<4sIIII", data)
        assert magic == b"glTF" and size == len(data) and chunk_type == 0x4E4F534A
        doc = json.loads(data[20:20 + chunk_size])
        doc["asset"]["generator"] = tag
        body = json.dumps(doc).encode()
        body += b" " * (-len(body) % 4)
        other = data[20 + chunk_size:]
        return save(obj, struct.pack("<4sIIII", magic, version, 20 + len(body) + len(other),
                                     len(body), chunk_type) + body + other)

    returned = initial["rig"]["returned"]
    rig = returned["versions"][returned["current"]]
    receiving = dict(initial, completed=12, revision=initial["revision"] + 1)
    pending = copy.deepcopy(initial)
    pending["revision"] += 2
    accepted = copy.deepcopy(kept)
    accepted["revision"] += 3
    c = accepted["polish"]["corrections"]
    correction = c["versions"][c["current"]]
    correction["preview"] = distinct_preview(correction["preview"], "Workbench fixture")
    correction["proof"] = report(correction["proof"], {"previewHash": correction["preview"]["sha256"]})
    pending.setdefault("polish", dict(scan=None, versions=[], current=None))["corrections"] = dict(
        versions=[dict(correction, accepted=False)], pending=0, current=None)
    repaired = copy.deepcopy(accepted)
    repaired["revision"] += 1
    t = repaired["polish"]["versions"][repaired["polish"]["current"]]
    t["before_preview"] = correction["preview"]
    t["preview"] = distinct_preview(t["preview"], "Texture fixture")
    t["report"] = report(t["report"], {"previewHash": t["preview"]["sha256"],
                                      "beforePreviewSha256": t["before_preview"]["sha256"]})
    accepted["polish"]["versions"] = []
    accepted["polish"]["current"] = None

    def args(route, record):
        return dict(projectId=aid, id=CHAR, expectedRevision=route["revision"],
                    artifactId=record["model"]["sha256"])

    guard = temp / "never-blender"
    called = temp / "called"
    guard.write_text(f'#!/bin/sh\nprintf called > "{called}"\nexit 90\n')
    guard.chmod(0o700)
    os.environ["AETHERFLOW_BLENDER"] = str(guard)
    with Client(binary, a) as client, Client(binary, b) as foreign:
        catalog = {x["name"]: x for x in client.rpc("tools/list")["tools"]}
        assert catalog[TOOL]["annotations"]["readOnlyHint"]
        assert catalog[TOOL]["annotations"]["idempotentHint"]
        assert "guided_asset_preview_retry" not in catalog

        def get(request, fail=None):
            before = inventory(a)
            out = client.call(TOOL, request, fail=fail)
            assert inventory(a) == before
            if out is not None:
                assert str(a) not in json.dumps(out)
                assert out["byteVerification"] == "sha256Matched"
                assert out["status"] == "verifiedSavedPreview"
                assert not any(out[k] for k in ("livePreviewChecked",
                    "legacyProcessingIdentityChecked", "deformationQualityVerified"))
            return out

        def active(route, record, kind, proof="proof"):
            emit(index, route)
            request = args(route, record)
            assert client.call("guided_workflow_get", {"id": CHAR})["savedPreviewStatus"] == dict(
                tool=TOOL, byteVerification="notChecked", arguments=request)
            out = get(request)
            assert out["sourceHash"] == request["artifactId"]
            assert out["sourceKind"] == kind
            assert out["previewHash"] == record["preview"]["sha256"]
            assert out["previewBytes"] == record["preview"]["bytes"]
            assert out["proofSha256"] == record[proof]["sha256"]
            assert out["rigReviewApproved"] == (route["completed"] > 12)
            return request, out

        get(dict(args(initial, rig), id=DECOY, expectedRevision=0), "No saved preview")
        assert "savedPreviewStatus" not in client.call("guided_workflow_get", {"id": DECOY})
        req, _ = active(receiving, rig, "returned-rig")
        foreign.call(TOOL, req, fail="project does not match")
        get(req | {"path": "/tmp/not-managed.glb"}, "Unknown argument")
        glb = path(rig["preview"])
        raw = glb.read_bytes()
        glb.write_bytes(bytes([raw[0] ^ 1]) + raw[1:])
        get(req, "active saved preview GLB failed its SHA-256")
        glb.write_bytes(raw)
        get(req)
        get(args(initial, rig), "revision changed")
        req, _ = active(pending, rig, "returned-rig")
        get(args(pending, correction), "No saved preview binding")
        req, _ = active(accepted, correction, "accepted-workbench-correction")
        get(args(accepted, rig), "No saved preview binding")
        glb = path(correction["preview"])
        raw = glb.read_bytes()
        glb.unlink()
        get(req, "Cannot open the registered")
        glb.write_bytes(raw)
        get(req)

        stale = copy.deepcopy(accepted)
        corr = stale["polish"]["corrections"]["versions"][c["current"]]
        corr["proof"] = report(corr["proof"], {"previewHash": rig["preview"]["sha256"]})
        emit(index, stale)
        get(req, "no longer matches the exact correction")
        req, result = active(repaired, t, "texture-repair", "report")
        assert result["previewHash"] not in (rig["preview"]["sha256"], correction["preview"]["sha256"])
    with Client(binary, a) as client:
        assert client.call(TOOL, req) == result
    assert not called.exists()
    print("PASS: saved previews via native stdio: unapproved rig, accepted Workbench and texture repair; "
          "pending/old/foreign/no binding, stale revision, tampered or missing GLB and misbound proof "
          "refused, restart, no writes or Blender.")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "character_fixture", "initial_route", "kept_route"):
        p.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
    args = p.parse_args()
    with tempfile.TemporaryDirectory() as td:
        run(args.binary, args.character_fixture / "production-files",
            json.loads(args.initial_route.read_bytes()), json.loads(args.kept_route.read_bytes()), Path(td))
