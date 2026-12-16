#!/usr/bin/env python3
"""Exercise all native prop job MCP reads on disposable copies of a GUI fixture."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_unity_draft_mcp import Client


def snapshot(root):
    return {f.relative_to(root).as_posix(): hashlib.sha256(f.read_bytes()).hexdigest()
            for f in root.rglob("*") if f.is_file() and not f.is_symlink()}


def emit(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")


def run(binary, fixture, root):
    a, b = root / "alpha", root / "beta"
    shutil.copytree(fixture / "alpha", a)
    shutil.copytree(fixture / "beta", b)
    project_a = json.loads((a / "aetherflow-project.json").read_text())["id"]
    project_b = json.loads((b / "aetherflow-project.json").read_text())["id"]
    raw_catalog = json.loads((a / "assets.json").read_text())
    card = next(card for card in raw_catalog["catalog"]["entries"] if card.get("prop_jobs"))
    other = next(c for c in raw_catalog["catalog"]["entries"] if c["id"] != card["id"])
    assert card["name"] == other["name"]
    job = card["prop_jobs"][0]
    other_job = job | {"id": "prop-job-OtherJob1234", "title": "Another trim"}
    card["prop_jobs"].append(other_job)
    emit(a / "assets.json", raw_catalog)
    target = a / "assets" / card["id"]
    path = target / "review.json"
    initial = path.read_bytes()
    review = json.loads(initial)["review"]
    candidate = review["candidate"]
    assert candidate["prop_return"]["job_id"] == job["id"]
    asset_id = card["id"]
    args = dict(projectId=project_a, assetId=asset_id, id=job["id"])
    choose = args | {"id": other_job["id"]}
    old_a, old_b = snapshot(a), snapshot(b)
    with Client(binary, a) as x, Client(binary, b) as y:
        advertised = {t["name"]: t["annotations"] for t in x.rpc("tools/list")["tools"]}
        for name in ("asset_job_list", "asset_job_get", "asset_job_validate"):
            assert advertised[name]["readOnlyHint"]
        assert not advertised["asset_job_create"]["readOnlyHint"]
        assert not advertised["asset_job_model_import"]["readOnlyHint"]
        first = x.call("asset_job_list", dict(projectId=project_a, query="trim", limit=1))
        assert first["pagination"]["nextOffset"] == 1 and len(first["jobs"]) == 1
        exact = x.call("asset_job_list", dict(projectId=project_a, assetId=asset_id, limit=1, offset=1))
        assert exact["jobs"][0]["id"] == other_job["id"] and exact["pagination"]["nextOffset"] is None
        assert x.call("asset_job_list", dict(projectId=project_a, assetId=other["id"]))["jobs"] == []
        assert y.call("asset_job_list", dict(projectId=project_b))["jobs"] == []
        y.call("asset_job_get", args, fail="does not match")
        y.call("asset_job_get", args | {"projectId": project_b}, fail="not found on that card")
        x.call("asset_job_get", args | {"assetId": other["id"]}, fail="not found on that card")
        x.call("asset_job_validate", args | {"path": "/tmp/not-allowed"}, fail="unknown argument")
        get = x.call("asset_job_get", args)
        assert get["contract"] == "native_manual_prop_v1" and get["state"] == "candidate_pending_review"
        assert get["integrityVerified"] is None and get["fileChecks"] is None
        assert get["readyForManualReturn"] is None and not get["executesActions"]
        assert get["uiActions"] == ["Review Candidate"]
        assert get["review"]["candidate"]["sha256"] == candidate["id"]
        assert get["review"]["candidate"]["fromThisJob"]
        assert not get["review"]["current"]["fromThisJob"]
        verify = x.call("asset_job_validate", args)
        assert verify["integrityVerified"] and not verify["readyForManualReturn"]
        assert {k["member"] for k in verify["fileChecks"]} == {"source_original", "source_preview", "current", "candidate"}
        assert all(k["verified"] for k in verify["fileChecks"])
        displaced = x.call("asset_job_validate", choose)
        assert displaced["state"] == "other_candidate_pending"
        assert displaced["returnBlockers"] == ["another_candidate_pending"]
        assert displaced["uiActions"] == ["Continue work"]
        assert snapshot(a) == old_a and snapshot(b) == old_b

    with Client(binary, a) as x, Client(binary, b) as y:
        assert x.call("asset_job_get", args) == get
        emit(path, {"format": 1, "review": review | {"candidate": None}})
        ready = x.call("asset_job_validate", args)
        assert ready["state"] == "awaiting_manual_return"
        assert ready["readyForManualReturn"] and ready["uiActions"] == ["Export handoff", "Return GLB…"]
        source = job["reference"]["image"]
        image = a / "gallery-media" / (source["sha256"] + "." + source["extension"])
        saved = image.read_bytes()
        image.write_bytes(b"edited image")
        before = snapshot(a)
        assert x.call("asset_job_get", args)["state"] == "awaiting_manual_return"
        invalid = x.call("asset_job_validate", args)
        assert invalid["integrityVerified"] is False
        assert invalid["returnBlockers"] == ["source_original_unverified"] and invalid["uiActions"] == []
        assert snapshot(a) == before
        image.write_bytes(saved)
        emit(path, {"format": 1, "review": review | {
            "current": {k: v for k, v in candidate.items() if k != "prop_return"},
            "previous": review["current"], "candidate": None,
        }})
        stale = x.call("asset_job_validate", args)
        assert stale["state"] == "current_changed" and stale["integrityVerified"]
        assert stale["review"]["previous"]["sha256"] == job["baseline_sha256"]
        assert stale["returnBlockers"] == ["current_sha256_changed"]
        emit(path, {"format": 1, "review": review | {
            "current": candidate, "previous": review["current"], "candidate": None,
        }})
        done = x.call("asset_job_validate", args)
        assert done["state"] == "return_is_current" and done["review"]["current"]["fromThisJob"]
        card["kind"] = "modular"
        emit(a / "assets.json", raw_catalog)
        closed = x.call("asset_job_validate", args)
        assert closed["returnBlockers"] == ["card_no_longer_prop"] and not closed["uiActions"]
        card["kind"] = "prop"
        emit(a / "assets.json", raw_catalog)
        path.write_bytes(initial)
        assert snapshot(a) == old_a and snapshot(b) == old_b
    print("PASS: native prop MCP tools are scoped, byte-verifying on demand, restart-safe and read-only; same-name cards, other Candidate, changed Current, corrupt source and closed route checked.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("fixture", type=Path, help="Two disposable GPUI projects (alpha has one saved job and its Candidate)")
    args = cli.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        run(args.binary.resolve(strict=True), args.fixture.resolve(strict=True), Path(temp))
