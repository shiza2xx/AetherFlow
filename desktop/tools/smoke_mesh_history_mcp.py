#!/usr/bin/env python3
"""Real stdio QA for the narrow native counterpart of Guided candidate history."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import shutil
import tempfile

from smoke_mesh_pair_mcp import CHAR, Client, digest, emit, inventory

LIST = "guided_candidates_list"
RESTORE = "guided_candidate_restore"


def request(client, tool, args, fails=None):
    raw = client.rpc("tools/call", {"name": tool, "arguments": args})
    out = json.loads(raw["content"][0]["text"])
    encoded = json.dumps(out)
    assert "production-files" not in encoded and '"path"' not in encoded and "Atelier head.gltf" not in encoded
    assert raw["isError"] == bool(fails) and out["ok"] != bool(fails), out
    if fails:
        assert fails in out["error"]["message"], out
        return None
    return out["data"]


def run(binary, parent, fixture):
    original = fixture / "characters" / CHAR / "production.json"
    seed = json.loads(original.read_bytes())
    original_hash = digest(original)
    assert seed["completed"] == 6 and len(seed["items"]["segmented-body"]) == 4
    alpha, beta = parent / "A", parent / "B"
    shutil.copytree(fixture, alpha)
    shutil.copytree(fixture, beta)
    for project, marker in ((alpha, "project-HistoryAlph1"), (beta, "project-HistoryBeta1")):
        m = project / "aetherflow-project.json"
        emit(m, json.loads(m.read_bytes()) | {"id": marker})
    i = alpha / "characters" / CHAR / "production.json"
    j = beta / "characters" / CHAR / "production.json"
    b0 = inventory(beta)
    before = inventory(alpha)
    baseline = dict(projectId="project-HistoryAlph1", id=CHAR, slotId="segmented-body",
                    expectedRevision=seed["revision"], expectedSourceSha256s=seed["source"])
    candidates = seed["items"]["segmented-body"]
    restore = baseline | dict(candidateId="native-segmented-body-v3", expectedSha256=candidates[2]["sha256"],
                              idempotencyKey="restore-exact-rejected-3")
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        meta = {r["name"]: r for r in a.rpc("tools/list")["tools"]}
        assert meta[LIST]["annotations"]["readOnlyHint"]
        assert not meta[RESTORE]["annotations"]["readOnlyHint"]
        assert meta[RESTORE]["annotations"]["idempotentHint"]
        flow = a.call("guided_workflow_get", {"id": CHAR})
        assert flow["meshCandidateHistory"]["slots"] == ["segmented-head", "segmented-body"]
        assert flow["meshCandidateHistory"]["expectedSourceSha256s"] == seed["source"]

        result = request(a, LIST, baseline)
        assert result["revision"] == seed["revision"] and result["completed"] == 6
        assert [x["candidateId"] for x in result["candidates"]] == ["native-segmented-body-v1", "native-segmented-body-v2", "native-segmented-body-v3", "native-segmented-body-v4"]
        assert [x["reviewStatus"] for x in result["candidates"]] == ["superseded", "superseded", "rejected", "pending"]
        assert [x["restoredFrom"] for x in result["candidates"]] == [None, None, "native-segmented-body-v1", "native-segmented-body-v3"]
        assert [x["current"] for x in result["candidates"]] == [False, False, False, True]
        assert [x["hash"] for x in result["candidates"]] == [v["sha256"] for v in candidates]
        assert len(request(a, LIST, baseline | {"slotId": "segmented-head"})["candidates"]) == 1
        request(b, LIST, baseline, "does not match this session")
        request(a, LIST, baseline | {"id": "character-ZZZZZZ"}, "Character not found")
        request(a, LIST, baseline | {"expectedRevision": seed["revision"] - 1}, "revision changed")
        request(a, LIST, baseline | {"expectedSourceSha256s": ["1" * 64]}, "source binding changed")
        request(a, LIST, baseline | {"slotId": "mesh-head"}, "active production stage")
        request(a, RESTORE, restore | {"slotId": "segmented-head"}, "native candidateId")
        request(a, RESTORE, restore | {"candidateId": "electron-id"}, "native candidateId")
        request(a, RESTORE, restore | {"expectedSha256": "0" * 64}, "not available")
        request(a, RESTORE, restore | {"candidateId": "native-segmented-body-v4"}, "not available")
        assert inventory(alpha) == before and inventory(beta) == b0

        # Damage one real separate glTF dependency; the bounded API must not
        # print its original pathname or stage a partially verified reference.
        origin = next(x for x in seed["gltf_inputs"] if x["slot"] == "segmented-body" and x["version"] == 2)
        dependency = next(x for x in origin["originals"] if x["extension"] == "gltf")
        raw_path = i.parent / "production-files" / (dependency["sha256"] + "." + dependency["extension"])
        raw = raw_path.read_bytes()
        raw_path.write_bytes(b"\0" * len(raw))
        request(a, RESTORE, restore, "source package did not verify")
        raw_path.write_bytes(raw)
        assert i.read_bytes() == original.read_bytes()

        changed = request(a, RESTORE, restore)
        assert changed["revision"] == seed["revision"] + 1 and changed["completed"] == 6
        assert not changed["replayed"] and not changed["approvalChanged"] and not changed["stageAdvanced"]
        assert changed["byteVerification"] == "sha256Matched"
        candidate = changed["candidate"]
        assert candidate["candidateId"] == "native-segmented-body-v5" and candidate["restoredFrom"] == "native-segmented-body-v3"
        assert candidate["reviewStatus"] == "pending" and candidate["hash"] == candidates[2]["sha256"]
        cold = json.loads(i.read_bytes())
        assert cold["items"]["segmented-body"][:-1] == candidates and cold["items"]["segmented-body"][-1] == candidates[2]
        assert next(x for x in cold["gltf_inputs"] if x["slot"] == "segmented-body" and x["version"] == 4) == origin | {"version":4}
        assert cold["items"] | {"segmented-body": candidates} == seed["items"]
        assert cold["mesh_rejections"] == seed["mesh_rejections"]
        assert cold["mesh_restores"][:-1] == seed["mesh_restores"]
        changed_files = {p for p,v in inventory(alpha).items() if p in before and v != before[p]}
        assert changed_files == {str(i.relative_to(alpha))}
        assert j.read_bytes() == original.read_bytes()

    snapshot = i.read_bytes()
    with Client(binary, alpha) as reopened:
        again = request(reopened, RESTORE, restore)
        assert again["replayed"] and again["candidate"] == candidate
        assert i.read_bytes() == snapshot
        request(reopened, RESTORE, restore | {"candidateId": "native-segmented-body-v2", "expectedSha256": candidates[1]["sha256"]},
                "different restore")
        competing = restore | {"expectedRevision": changed["revision"], "candidateId": "native-segmented-body-v2",
                              "expectedSha256": candidates[1]["sha256"]}
        with Client(binary, alpha) as other, ThreadPoolExecutor(2) as pool:
            jobs = [pool.submit(c.rpc, "tools/call", {"name":RESTORE, "arguments":competing | {"idempotencyKey":f"race-restore-{n}"}})
                    for n,c in enumerate((reopened, other))]
            results = [f.result() for f in jobs]
        assert sum(not x["isError"] for x in results) == 1, results
        final = json.loads(i.read_bytes())
        assert final["revision"] == seed["revision"] + 2 and final["completed"] == 6
        assert final["items"]["segmented-body"][-1] == candidates[1]
        request(reopened, RESTORE, restore, "no longer live")
        newest = request(reopened, LIST, baseline | {"expectedRevision": final["revision"]})
        assert newest["candidates"][-1]["reviewStatus"] == "pending"
    # A portable copy can carry the saved history, but the prior bare request
    # and retry receipt are not accepted as a write in another project.
    assert inventory(beta) == b0
    j.write_bytes(snapshot)
    with Client(binary, beta) as copied:
        request(copied, RESTORE, restore | {"projectId":"project-HistoryBeta1"}, "revision changed")
        assert j.read_bytes() == snapshot
    assert digest(original) == original_hash
    print("Real stdio: exact GLB and 17-source glTF lineage, restart replay, rejected restore pending, stale/tamper/race refused; one slot changed only.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("fixture", type=Path, help="Local native Phase 6 q414-style test project")
    parser.add_argument("--scratch", type=Path)
    a = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="guided-mesh-history-mcp-", dir=a.scratch) as out:
        run(a.binary.resolve(), Path(out), a.fixture.resolve())


if __name__ == "__main__":
    main()
