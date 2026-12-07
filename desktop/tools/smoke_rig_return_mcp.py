#!/usr/bin/env python3
"""Exercise saved returned-rig checks over the actual native MCP stdio server."""
import argparse
import json
from pathlib import Path
import tempfile

from smoke_rig_handoff_mcp import CHAR, DECOY, emit, install, inventory, sha
from smoke_unity_draft_mcp import Client

TOOL = "guided_rig_return_verify"


def version(index):
    return index["rig"]["returned"]["versions"][index["rig"]["returned"]["current"]]


def install_files(src, index, active):
    directory = index.parent / "production-files"
    files = {}
    for key in ["input", "model", "proof"]:
        record = active[key]
        name = f'{record["sha256"]}.{record["extension"]}'
        body = (src / "production-files" / name).read_bytes()
        assert len(body) == record["bytes"] and sha(body) == record["sha256"], key
        path = directory / name
        path.write_bytes(body)
        files[key] = path
    assert not (directory / (active["preview"]["sha256"] + ".glb")).exists()
    return files


def request(client, root, args, failure=None):
    raw = client.rpc("tools/call", {"name": TOOL, "arguments": args})
    result = json.loads(raw["content"][0]["text"])
    assert raw["isError"] == bool(failure) and result["ok"] != bool(failure), result
    serialized = json.dumps(result)
    assert str(root) not in serialized and "production-files" not in serialized, result
    if failure:
        assert failure in result["error"]["message"], result
    else:
        assert '"path"' not in serialized and '"hashes"' not in serialized and '"meshes"' not in serialized
        return result["data"]


def run(binary, parent, early, final):
    alpha, beta = parent / "alpha", parent / "beta"
    aid, bid = "project-RigBackAlpha", "project-RigBackBetaa"
    ai, ar, (a_receipt, _) = install(alpha, aid, final)
    bi, br, (b_receipt, _) = install(beta, bid, early)
    recent, older = version(ar), version(br)
    assert recent["proof"]["sha256"] != older["proof"]["sha256"]
    assert recent["input"]["sha256"] != older["input"]["sha256"]
    assert a_receipt.stem == b_receipt.stem
    a = install_files(final, ai, recent)
    old_at_alpha = install_files(early, ai, older)
    b = install_files(early, bi, older)
    ar["rig"]["returned"]["versions"].insert(0, older)
    ar["rig"]["returned"]["current"] = 1
    ar["revision"] += 1
    emit(ai, ar)
    # Test pre-approval, using the real returned evidence from Stage 13.
    br["completed"] = 12
    br["revision"] += 1
    emit(bi, br)
    qa = dict(projectId=aid, characterId=CHAR, expectedRevision=ar["revision"],
              expectedAuditSha256=a["proof"].stem)
    qb = dict(projectId=bid, characterId=CHAR, expectedRevision=br["revision"],
              expectedAuditSha256=b["proof"].stem)
    oa, ob = inventory(alpha), inventory(beta)

    with Client(binary, alpha) as ca, Client(binary, beta) as cb:
        catalog = ca.rpc("tools/list")["tools"]
        advertised = next(t for t in catalog if t["name"] == TOOL)
        assert advertised["annotations"]["readOnlyHint"]
        assert not advertised["inputSchema"]["additionalProperties"]
        assert not any(t["name"] == "guided_validate" for t in catalog)
        for conn, project, query, files, receipt, row, approved in [
            (ca, alpha, qa, a, a_receipt, recent, True),
            (cb, beta, qb, b, b_receipt, older, False)
        ]:
            discovery = conn.call("guided_workflow_get", {"id": CHAR})
            assert discovery["revision"] == query["expectedRevision"]
            assert discovery["savedRigReturn"] == dict(
                auditSha256=files["proof"].stem, byteVerification="notChecked",
                reviewApproved=approved, deformationQualityVerified=False)
            result = request(conn, project, query)
            assert result["projectId"] == query["projectId"] and result["characterId"] == CHAR
            assert result["reviewApproved"] == approved
            assert result["recorded"]["bones"] == row["bones"]
            assert result["recorded"]["weightedVertices"] == row["weighted_vertices"]
            assert result["preview"] == dict(sha256=row["preview"]["sha256"],
                                             byteVerification="notChecked", recordedRestPose=True)
            for flag in ["deformationQualityVerified", "providerSubmissionVerified", "unityImportVerified"]:
                assert result[flag] is False
            for role, p in [("audit", files["proof"]), ("returnedFbx", files["input"]),
                            ("restoredBlend", files["model"]), ("handoffReceipt", receipt)]:
                assert result[role] == dict(sha256=sha(p.read_bytes()), sizeBytes=p.stat().st_size,
                                            byteVerification="sha256Matched")

        # A true older audit and its actual managed bytes remain indexed under
        # the same route. No digest-based fallback to historical candidates.
        assert sha(old_at_alpha["proof"].read_bytes()) == qb["expectedAuditSha256"]
        request(ca, alpha, qa | {"expectedAuditSha256": qb["expectedAuditSha256"]}, "not the active")
        request(cb, beta, qa, "project does not match")
        request(ca, alpha, qa | {"characterId": DECOY, "expectedRevision": 0}, "No active saved")
        request(ca, alpha, qa | {"expectedRevision": qa["expectedRevision"] - 1}, "revision changed")
        request(ca, alpha, qa | {"path": "/tmp/anything"}, "Unknown argument")
        assert inventory(alpha) == oa and inventory(beta) == ob

        for p, label in [(a_receipt,"rig handoff receipt"), (a["proof"],"returned-rig audit"),
                         (a["input"],"returned rig FBX"), (a["model"],"restored rig BLEND")]:
            original = p.read_bytes()
            p.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
            damaged = inventory(alpha)
            request(ca, alpha, qa, label + " failed its SHA-256")
            assert inventory(alpha) == damaged
            p.write_bytes(original)
        assert inventory(alpha) == oa

        # A new registered checksum is not enough if the audit links the wrong
        # handoff. This altered metadata fixture is not a new rigging run.
        initial = bi.read_bytes()
        wrong = json.loads(b["proof"].read_bytes())
        wrong["handoffSha256"] = "0" * 64
        body = json.dumps(wrong).encode()
        forged = b["proof"].with_name(sha(body) + ".json")
        forged.write_bytes(body)
        old_proof = older["proof"].copy()
        older["proof"].update(sha256=sha(body), bytes=len(body))
        emit(bi, br)
        damaged = inventory(beta)
        request(cb, beta, qb | {"expectedAuditSha256": sha(body)}, "does not match the active")
        assert inventory(beta) == damaged
        older["proof"] = old_proof
        bi.write_bytes(initial)
        forged.unlink()
        assert inventory(beta) == ob

        # Reopen the receive stage: a new route revision and no active return.
        br["rig"]["returned"]["current"] = None
        br["revision"] += 1
        emit(bi, br)
        inactive = inventory(beta)
        assert cb.call("guided_workflow_get", {"id": CHAR})["savedRigReturn"] is None
        request(cb, beta, qb | {"expectedRevision": br["revision"]}, "No active saved")
        assert inventory(beta) == inactive and inventory(alpha) == oa
        print(f"PASS: {len(catalog)} tools. Two real rig returns, old audit rejection, four byte checks, "
              "pre-approval and reopen verified; preview bytes and deformation were not checked.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("stage_13", type=Path)
    cli.add_argument("stage_16", type=Path)
    args = cli.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        run(args.binary.resolve(strict=True), Path(tmp), args.stage_13.resolve(strict=True),
            args.stage_16.resolve(strict=True))
