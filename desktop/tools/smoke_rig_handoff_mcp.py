#!/usr/bin/env python3
"""Verify the native Rig handoff tool with two existing native fixture routes.

Pass a completed Stage 16 character directory and a Stage 12 directory with a
saved manual rig handoff. No external software or live provider is started.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import tempfile

from smoke_unity_draft_mcp import Client

CHAR = "character-AABBCC"
DECOY = "character-DDEEFF"
TOOL = "guided_rig_handoff_verify"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def emit(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value), encoding="utf-8")


def inventory(root):
    return {
        str(path.relative_to(root)): (
            ("link", os.readlink(path)) if path.is_symlink() else
            ("dir",) if path.is_dir() else
            ("file", sha(path.read_bytes()))
        ) for path in root.rglob("*")
    }


def install(root, project_id, source):
    emit(root / "aetherflow-project.json", dict(format=1, id=project_id, name="Rig Workshop"))
    route = json.loads((source / "production.json").read_bytes())
    refs = [dict(id=digest, name="Reference.png", extension="png") for digest in route["source"]]
    emit(root / "characters.json", dict(format=1, catalog=dict(active=DECOY, entries=[
        dict(id=cid, name="Same Character", stage="review", references=r, exported=None)
        for cid, r in [(CHAR, refs), (DECOY, [])]
    ])))
    card = root / "characters" / CHAR
    index = card / "production.json"
    emit(index, route)
    rig = route["rig"]
    receipt = rig["handoffs"][rig["handoff"]]["receipt"]
    fbx = rig["sources"][rig["source"]]["mesh"]
    objects = card / "production-files"
    objects.mkdir()
    files = []
    for record in (receipt, fbx):
        name = f'{record["sha256"]}.{record["extension"]}'
        body = (source / "production-files" / name).read_bytes()
        assert len(body) == record["bytes"] and sha(body) == record["sha256"]
        path = objects / name
        path.write_bytes(body)
        files.append(path)
    return index, route, files


def checked(client, root, arguments, error=None):
    raw = client.rpc("tools/call", {"name": TOOL, "arguments": arguments})
    result = json.loads(raw["content"][0]["text"])
    assert raw["isError"] == bool(error), result
    assert result["ok"] != bool(error), result
    serialized = json.dumps(result)
    assert str(root) not in serialized and "production-files" not in serialized, result
    if error:
        assert error in result["error"]["message"], result
    else:
        assert '"path"' not in serialized and '"upload"' not in serialized, result
        return result["data"]


def run(binary, parent, alpha_source, beta_source):
    alpha, beta = parent / "alpha", parent / "beta"
    aid, bid = "project-RigHandAlpha", "project-RigHandBetaa"
    ai, ar, (recipe, mesh) = install(alpha, aid, alpha_source)
    bi, br, (old_recipe, beta_mesh) = install(beta, bid, beta_source)
    assert ar["completed"] == 16 and br["completed"] == 12, (ar["completed"], br["completed"])

    # Keep an authentic earlier receipt on disk in Beta while recording
    # a distinct receipt encoding of the same, valid FBX binding as active.
    original_beta = json.loads(old_recipe.read_bytes())
    newer = json.dumps(original_beta, indent=None, sort_keys=True).encode()
    assert sha(newer) != old_recipe.stem
    beta_recipe = old_recipe.with_name(sha(newer) + ".json")
    beta_recipe.write_bytes(newer)
    br["rig"]["handoffs"].append(dict(
        source=br["rig"]["source"],
        receipt=dict(br["rig"]["handoffs"][0]["receipt"], sha256=sha(newer), bytes=len(newer)),
    ))
    br["rig"]["handoff"] = len(br["rig"]["handoffs"]) - 1
    br["revision"] += 1
    emit(bi, br)
    exact_a = dict(projectId=aid, characterId=CHAR, expectedRevision=ar["revision"],
                   expectedReceiptSha256=recipe.stem)
    exact_b = dict(projectId=bid, characterId=CHAR, expectedRevision=br["revision"],
                   expectedReceiptSha256=beta_recipe.stem)
    base_a, base_b = inventory(alpha), inventory(beta)

    with Client(binary, alpha) as a, Client(binary, beta) as b:
        tools = a.rpc("tools/list")["tools"]
        advertised = next(t for t in tools if t["name"] == TOOL)
        assert advertised["annotations"]["readOnlyHint"]
        assert not advertised["inputSchema"]["additionalProperties"]
        assert not any(t["name"] == "guided_handoff_inspect" for t in tools)
        for connection, scope, request, real_receipt, real_mesh in [
            (a, alpha, exact_a, recipe, mesh), (b, beta, exact_b, beta_recipe, beta_mesh)
        ]:
            discovery = connection.call("guided_workflow_get", {"id": CHAR})
            assert discovery["revision"] == request["expectedRevision"]
            assert discovery["savedRigHandoff"] == dict(
                receiptSha256=real_receipt.stem, byteVerification="notChecked")
            result = checked(connection, scope, request)
            assert result["handoffStep"] == "rig-manual"
            assert result["projectId"] == request["projectId"] and result["characterId"] == CHAR
            for key, path in [("receipt", real_receipt), ("fbx", real_mesh)]:
                assert result[key] == dict(sha256=sha(path.read_bytes()),
                                            sizeBytes=path.stat().st_size,
                                            byteVerification="sha256Matched")
            for flag in ["exportDirectoryChecked", "providerSubmissionVerified", "returnedRigVerified"]:
                assert result[flag] is False

        checked(a, alpha, exact_a | {"projectId": bid}, "project does not match")
        checked(b, beta, exact_a, "project does not match")
        checked(a, alpha, exact_a | {"characterId": "character-ZZZZZZ"}, "Character not found")
        checked(a, alpha, exact_a | {"characterId": DECOY, "expectedRevision": 0}, "No active saved")
        checked(a, alpha, exact_a | {"expectedRevision": ar["revision"] - 1}, "revision changed")
        checked(b, beta, exact_b | {"expectedReceiptSha256": old_recipe.stem}, "not the active")
        checked(a, alpha, exact_a | {"expectedReceiptSha256": beta_recipe.stem}, "not the active")
        checked(a, alpha, exact_a | {"path": "/tmp/not-allowed"}, "Unknown argument")
        assert inventory(alpha) == base_a and inventory(beta) == base_b

        for path, error in [(mesh, "FBX failed its SHA-256"), (recipe, "receipt failed its SHA-256")]:
            body = path.read_bytes()
            path.write_bytes(bytes([body[0] ^ 1]) + body[1:])
            damaged = inventory(alpha)
            checked(a, alpha, exact_a, error)
            assert inventory(alpha) == damaged
            path.write_bytes(body)
        if os.name == "posix":
            backup = mesh.read_bytes()
            mesh.unlink()
            mesh.symlink_to(beta_mesh)
            changed = inventory(alpha)
            checked(a, alpha, exact_a, "Cannot open the registered")
            assert inventory(alpha) == changed
            mesh.unlink()
            mesh.write_bytes(backup)
        assert inventory(alpha) == base_a and inventory(beta) == base_b

        # A registered digest and internally matching bytes alone are not
        # enough: the receipt still has to declare the exact source binding.
        beta_index = bi.read_bytes()
        forged = dict(original_beta, fittedModelSha256="0" * 64)
        forged = json.dumps(forged).encode()
        forged_file = old_recipe.with_name(sha(forged) + ".json")
        forged_file.write_bytes(forged)
        br["rig"]["handoffs"][-1]["receipt"].update(sha256=sha(forged), bytes=len(forged))
        emit(bi, br)
        damaged = inventory(beta)
        checked(b, beta, exact_b | {"expectedReceiptSha256": sha(forged)}, "does not match the active FBX")
        assert inventory(beta) == damaged
        bi.write_bytes(beta_index)
        forged_file.unlink()
        assert inventory(beta) == base_b

        # Invalidate the card's reference binding without changing the route.
        catalog = alpha / "characters.json"
        original = catalog.read_bytes()
        data = json.loads(original)
        data["catalog"]["entries"][0]["references"] = []
        emit(catalog, data)
        damaged = inventory(alpha)
        checked(a, alpha, exact_a, "Source references changed")
        assert inventory(alpha) == damaged
        catalog.write_bytes(original)
        assert inventory(alpha) == base_a
        print(f"PASS: {len(tools)} native project tools; real FBX and receipt hashes verified "
              "in two isolated projects. No writes or path disclosure.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("stage_16", type=Path)
    cli.add_argument("stage_12", type=Path)
    args = cli.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        run(args.binary.resolve(strict=True), Path(tmp), args.stage_16.resolve(strict=True),
            args.stage_12.resolve(strict=True))
