#!/usr/bin/env python3
"""Read-only MCP checks against saved native Workbench fixtures. No Blender runs.

Supply a character fixture directory containing production-files and two phase
13 production.json snapshots: before any correction, and after accepting one.
The test reconstructs a pending review from the accepted correction's records.
"""
import argparse
import copy
import json
from pathlib import Path
import shutil
import tempfile

from smoke_rig_handoff_mcp import CHAR, DECOY, emit, inventory, sha
from smoke_unity_draft_mcp import Client

TOOL = "model_workbench_get_context"


def fixture(root, pid, objects, route):
    emit(root / "aetherflow-project.json", dict(format=1, id=pid, name="Workbench fixture"))
    refs = [dict(id=d, name="Reference.png", extension="png") for d in route["source"]]
    emit(root / "characters.json", dict(format=1, catalog=dict(active=DECOY, entries=[
        dict(id=cid, name="Same Character", stage="review", references=r, exported=None)
        for cid, r in [(CHAR, refs), (DECOY, [])]
    ])))
    folder = root / "characters" / CHAR
    emit(folder / "production.json", route)
    shutil.copytree(objects, folder / "production-files")
    return folder / "production.json"


def verify(client, project, args, error=None):
    response = client.rpc("tools/call", {"name": TOOL, "arguments": args})
    envelope = json.loads(response["content"][0]["text"])
    assert response["isError"] == bool(error) and envelope["ok"] != bool(error), envelope
    data = json.dumps(envelope)
    assert str(project) not in data and "production-files" not in data, envelope
    if error:
        assert error.lower() in envelope["error"]["message"].lower(), envelope
        return None
    assert '"path"' not in data
    return envelope["data"]


def run(binary, objects, initial, accepted, temp):
    assert initial["completed"] == accepted["completed"] == 13
    original = initial["rig"]["returned"]["versions"][initial["rig"]["returned"]["current"]]
    corrections = accepted["polish"]["corrections"]
    correction = corrections["versions"][corrections["current"]]
    old, new = original["model"]["sha256"], correction["model"]["sha256"]
    assert correction["parent"] == old and new != old
    pending = copy.deepcopy(initial)
    pending["revision"] = max(accepted["revision"], initial["revision"]) + 1
    pending.setdefault("polish", dict(scan=None, versions=[], current=None))["corrections"] = dict(versions=[dict(correction, accepted=False)], pending=0, current=None)

    alpha, beta = temp / "alpha", temp / "beta"
    aid, bid = "project-WbAlpha12345", "project-WbBeta123456"
    index = fixture(alpha, aid, objects, initial)
    fixture(beta, bid, objects, accepted)
    beta_initial = inventory(beta)

    def args(revision, digest):
        return dict(projectId=aid, id=CHAR, expectedRevision=revision, artifactId=digest)

    def assert_context(c, route, source, candidate):
        expected = args(route["revision"], source)
        before = inventory(alpha)
        action = c.call("guided_workflow_get", {"id": CHAR})["characterWorkbenchContext"]
        assert action == dict(tool=TOOL, slot="rigged-model", arguments=expected,
                              byteVerification="notChecked")
        info = verify(c, alpha, expected)
        assert info["sourceId"] == info["sourceHash"] == info["source"]["artifactId"] == source
        assert info["sourceKind"] == ("approved-returned-rig" if source == old
                                      else "accepted-workbench-correction")
        assert info["source"]["byteVerification"] == "sha256Matched"
        assert info["slot"] == "rigged-model" and info["purposes"] == ["textures"]
        assert info["projectId"] == aid and info["characterId"] == CHAR
        assert info["readOnly"] and not info["deformationQualityVerified"]
        assert info["canReviewInUi"] == bool(candidate)
        if candidate:
            assert info["candidate"] == dict(artifactId=new, sourceHash=old,
                auditSha256=correction["proof"]["sha256"], previewSha256=correction["preview"]["sha256"],
                status="pending-review", byteVerification="sha256Matched")
        else:
            assert info["candidate"] is None
        assert inventory(alpha) == before
        return expected

    with Client(binary, alpha) as c, Client(binary, beta) as b:
        tools = c.rpc("tools/list")["tools"]
        tool = next(t for t in tools if t["name"] == TOOL)
        assert tool["annotations"]["readOnlyHint"] and not tool["inputSchema"]["additionalProperties"]
        assert not any(t["name"] in ("model_workbench_begin_correction", "model_workbench_submit_correction",
                                    "model_workbench_review") for t in tools)
        unopened = dict(initial, completed=12)
        emit(index, unopened)
        assert "characterWorkbenchContext" not in c.call("guided_workflow_get", {"id": CHAR})
        verify(c, alpha, args(unopened["revision"], old), "Choose the active")
        emit(index, initial)
        a1 = assert_context(c, initial, old, False)
        verify(b, beta, a1, "project does not match")
        verify(c, alpha, a1 | {"id": DECOY, "expectedRevision": 0}, "Choose the active")
        verify(c, alpha, a1 | {"id": "character-ZZZZZZ"}, "Character not found")
        verify(c, alpha, a1 | {"path": "/tmp/unmanaged.blend"}, "Unknown argument")
        verify(c, alpha, a1 | {"artifactId": "anything.blend"}, "exact Workbench BLEND")
        emit(index, pending)
        a2 = assert_context(c, pending, old, True)
        verify(c, alpha, a1, "revision changed")
        verify(c, alpha, a2 | {"artifactId": new}, "Choose the active")
        emit(index, accepted)
        a3 = assert_context(c, accepted, new, False)
        verify(c, alpha, a3 | {"artifactId": old}, "Choose the active")
        verify(c, alpha, a3 | {"projectId": bid}, "project does not match")

        for record, expected in [
            (original["model"], "restored rig BLEND failed its SHA-256"),
            (correction["model"], "Workbench correction BLEND failed its SHA-256"),
            (correction["proof"], "Workbench correction audit failed its SHA-256"),
            (correction["preview"], (
                "restored rig preview" if correction["preview"]["sha256"] == original["preview"]["sha256"]
                else "Workbench correction preview"
            ) + " failed its SHA-256"),
        ]:
            file = index.parent / "production-files" / f'{record["sha256"]}.{record["extension"]}'
            body = file.read_bytes()
            file.write_bytes(bytes([body[0] ^ 1]) + body[1:])
            damaged = inventory(alpha)
            verify(c, alpha, a3, expected)
            assert inventory(alpha) == damaged
            file.write_bytes(body)

        # Valid rehashed metadata cannot substitute a different parent or card.
        directory = index.parent / "production-files"
        original_doc = json.loads((directory / (correction["proof"]["sha256"] + ".json")).read_bytes())
        for key, value, expected in [
            ("source_proof", "f" * 64, "audit no longer matches"),
            ("character", DECOY, "audit belongs to another character"),
        ]:
            forged = copy.deepcopy(accepted)
            entry = forged["polish"]["corrections"]["versions"][corrections["current"]]
            document = copy.deepcopy(original_doc)
            document["binding"][key] = value
            body = json.dumps(document).encode()
            digest = sha(body)
            (directory / (digest + ".json")).write_bytes(body)
            entry["proof"].update(sha256=digest, bytes=len(body))
            emit(index, forged)
            damaged = inventory(alpha)
            verify(c, alpha, a3, expected)
            assert inventory(alpha) == damaged and inventory(beta) == beta_initial

    print("PASS: real read-only MCP stdio, original/pending/accepted scope, stale/foreign/unmanaged input, "
          "byte corruption and wrong parent audit binding; no writes by MCP or Blender invocation.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("character_fixture", type=Path)
    cli.add_argument("before_index", type=Path)
    cli.add_argument("accepted_index", type=Path)
    options = cli.parse_args()
    with tempfile.TemporaryDirectory() as temporary:
        run(options.binary.resolve(strict=True), options.character_fixture / "production-files",
            json.loads(options.before_index.read_bytes()), json.loads(options.accepted_index.read_bytes()),
            Path(temporary))
