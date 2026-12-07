#!/usr/bin/env python3
"""Exercise the native color-view return through two isolated Rust stdio projects."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import tempfile

from smoke_project_mcp import png
from smoke_rig_handoff_mcp import emit, inventory, sha
from smoke_unity_draft_mcp import Client

CHAR = "character-AABBCC"
DECOY = "character-DDEEFF"
TOOL = "guided_color_view_stage"
FRONT = "reference-body-front"
BACK = "reference-body-back"
REVISION = 7


def fixture(root, project, tint):
    emit(root / "aetherflow-project.json", dict(format=1, id=project, name="Same Workshop"))
    card = root / "characters" / CHAR
    route = card / "production.json"
    refs = card / "references"
    refs.mkdir(parents=True)
    records = []
    for i, rgb in enumerate((tint, (24, 64, 128))):
        temp = refs / f"source-{i}.png"
        png(temp, rgb)
        digest = sha(temp.read_bytes())
        temp.rename(refs / f"{digest}.png")
        records.append(dict(name=f"Source {i}.png", id=digest, extension="png"))
    digests = [record["id"] for record in records]
    emit(root / "characters.json", dict(format=1, catalog=dict(active=DECOY, entries=[
        dict(id=cid, name="Same Character", stage="references", references=records, exported=None)
        for cid in (CHAR, DECOY)
    ])))
    emit(route, dict(format=1, revision=REVISION, completed=1, items={}, floors={}, source=digests))
    emit(root / "characters" / DECOY / "production.json",
         dict(format=1, revision=REVISION, completed=0, items={}, floors={}, source=[]))
    inbox = root / "production-image-inbox"
    inbox.mkdir()
    inset = inbox / "View.png"
    other = inbox / "Other.png"
    png(inset, tint[::-1])
    png(other, (85, 23, 12))
    args = dict(projectId=project, characterId=CHAR, expectedRevision=REVISION,
                expectedSourceSha256s=digests, slot=FRONT, fileName=inset.name,
                expectedSha256=sha(inset.read_bytes()))
    return args, route, inset, other


def call(client, args, failure=None):
    raw = client.rpc("tools/call", {"name": TOOL, "arguments": args})
    result = json.loads(raw["content"][0]["text"])
    assert raw["isError"] == bool(failure) and result["ok"] != bool(failure), result
    assert "production-files" not in json.dumps(result) and '"path"' not in json.dumps(result), result
    if failure:
        assert failure in result["error"]["message"], result
        return None
    return result["data"]


def run(binary, parent):
    alpha, beta = parent / "alpha", parent / "beta"
    ax, ar, av, alt = fixture(alpha, "project-ColorViewOne", (22, 38, 84))
    bx, br, bv, _ = fixture(beta, "project-ColorViewTwo", (82, 21, 54))
    base_b = inventory(beta)
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        advertised = next(t for t in a.rpc("tools/list")["tools"] if t["name"] == TOOL)
        assert not advertised["inputSchema"]["additionalProperties"]
        assert not advertised["annotations"]["readOnlyHint"]
        discovery = a.call("guided_workflow_get", {"id": CHAR})
        assert discovery["projectId"] == ax["projectId"] and discovery["revision"] == REVISION
        view_return = discovery["colorViewReturn"]
        assert view_return["expectedSourceSha256s"] == ax["expectedSourceSha256s"]
        assert len(view_return["emptySlots"]) == 8 and FRONT in view_return["emptySlots"]
        assert all(slot.startswith("reference-") for slot in view_return["emptySlots"])
        assert "depth-body-front" in discovery["next"]["missingSlots"]
        base_a = inventory(alpha)
        call(b, ax, "does not match this session")
        call(a, ax | {"characterId": "character-ZZZZZZ"}, "Character not found")
        call(a, ax | {"characterId": DECOY}, "active production stage")
        call(a, ax | {"expectedRevision": REVISION - 1}, "revision changed")
        call(a, ax | {"expectedSourceSha256s": list(reversed(ax["expectedSourceSha256s"]))},
             "saved source binding changed")
        for slot in ("depth-body-front", "mesh-body", "reference-body-diagonal"):
            call(a, ax | {"slot": slot}, "exact color view slot")
        for name in ("../View.png", "sub/View.png", "foo\\View.png", str(av), "View.png:stream"):
            call(a, ax | {"fileName": name}, "plain file name")
        call(a, ax | {"approve": True}, "Unknown argument")
        assert inventory(alpha) == base_a and inventory(beta) == base_b

        catalog = alpha / "characters.json"
        catalog_bytes = catalog.read_bytes()
        changed = json.loads(catalog_bytes)
        changed["catalog"]["entries"][0]["references"].reverse()
        emit(catalog, changed)
        call(a, ax, "saved source binding changed")
        call(a, ax | {"expectedSourceSha256s": list(reversed(ax["expectedSourceSha256s"]))},
             "Source references changed")
        assert "colorViewReturn" not in a.call("guided_workflow_get", {"id": CHAR})
        catalog.write_bytes(catalog_bytes)
        assert inventory(alpha) == base_a

        body = av.read_bytes()
        av.write_bytes(alt.read_bytes())
        changed = inventory(alpha)
        call(a, ax, "SHA-256 does not match")
        assert inventory(alpha) == changed
        av.write_bytes(body)
        for name, content, message in [("Wrong.webp", body, "format or SHA-256"),
                                        ("Broken.png", body[:32], "Inbox image is invalid")]:
            path = av.with_name(name)
            path.write_bytes(content)
            changed = inventory(alpha)
            call(a, ax | {"fileName": name, "expectedSha256": sha(content)}, message)
            assert inventory(alpha) == changed
            path.unlink()

        if os.name == "posix":
            av.unlink()
            for link in (os.symlink, os.link):
                link(bv, av)
                changed = inventory(alpha)
                call(a, ax, "not a regular project-local copy")
                assert inventory(alpha) == changed
                av.unlink()
            av.write_bytes(body)
            moved = av.parent.with_name("moved-inbox")
            av.parent.rename(moved)
            av.parent.symlink_to(bv.parent, target_is_directory=True)
            changed = inventory(alpha)
            call(a, ax, "not a regular project-local copy")
            assert inventory(alpha) == changed
            av.parent.unlink()
            moved.rename(av.parent)
        assert inventory(alpha) == base_a and inventory(beta) == base_b

        result = call(a, ax)
        assert (result["stage"], result["slot"], result["revision"]) == ("views", FRONT, REVISION + 1)
        assert result["projectId"] == ax["projectId"] and result["characterId"] == CHAR
        assert result["byteVerification"] == "sha256Matched"
        assert not result["reviewApproved"] and not result["stageAdvanced"]
        assert result["artifact"] == dict(sha256=sha(body), original=av.name, extension="png",
                                          bytes=len(body), triangles=None)
        stored = ar.parent / "production-files" / f"{sha(body)}.png"
        assert stored.read_bytes() == body and av.read_bytes() == body
        after = a.call("guided_workflow_get", {"id": CHAR})
        assert after["completed"] == 1 and after["next"]["key"] == "views"
        assert FRONT not in after["colorViewReturn"]["emptySlots"]
        assert after["fileVersions"] == {FRONT: [result["artifact"]]}
        assert inventory(beta) == base_b
        now = inventory(alpha)
        allowed = {str(p.relative_to(alpha)) for p in (ar, stored, stored.parent, alpha / ".characters.lock",
                                                       ar.parent / ".production.lock")}
        assert {k for k in (now.keys() | base_a.keys()) if now.get(k) != base_a.get(k)} <= allowed
        call(a, ax, "revision changed")
        call(a, ax | {"expectedRevision": after["revision"]}, "occupied")
        call(a, ax | {"expectedRevision": after["revision"], "fileName": alt.name,
                      "expectedSha256": sha(alt.read_bytes())}, "occupied")
        assert inventory(alpha) == now

        result_b = call(b, bx)
        assert result_b["artifact"]["sha256"] == sha(bv.read_bytes()) != sha(body)
        assert inventory(alpha) == now
        after_b = inventory(beta)
        # Two independent process writers with identical fresh revision, but
        # different bytes for the same empty slot: exactly one can commit.
        with Client(binary, alpha) as duplicate, ThreadPoolExecutor(2) as pool:
            inputs = [ax | {"slot": BACK, "expectedRevision": after["revision"]},
                      ax | {"slot": BACK, "expectedRevision": after["revision"], "fileName": alt.name,
                            "expectedSha256": sha(alt.read_bytes())}]
            futures = [pool.submit(c.rpc, "tools/call", {"name": TOOL, "arguments": req})
                       for c, req in zip((a, duplicate), inputs)]
            responses = [f.result() for f in futures]
        assert sorted(r["isError"] for r in responses) == [False, True], responses
        final = a.call("guided_workflow_get", {"id": CHAR})
        assert final["completed"] == 1 and final["revision"] == after["revision"] + 1
        assert set(final["fileVersions"]) == {FRONT, BACK}
        assert len(final["fileVersions"][BACK]) == 1
        assert inventory(beta) == after_b
    with Client(binary, alpha) as a:
        assert a.call("guided_workflow_get", {"id": CHAR}) == final
    print("QA-PASS: exact PNG bytes, two same-named projects and inactive cards, fresh occupied slot, "
          "revision/source/format/path guards, links, concurrent writers, and reopen")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--scratch", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="native-color-view-", dir=args.scratch) as root:
        run(args.binary.resolve(), Path(root))
