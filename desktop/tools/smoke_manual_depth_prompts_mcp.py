#!/usr/bin/env python3
"""Verify local manual depth prompt conditioning, not depth image generation."""
import argparse
from pathlib import Path
import tempfile

from smoke_color_view_mcp import BACK, CHAR, FRONT, REVISION, fixture
from smoke_manual_color_prompts_mcp import CONTEXT, HEAD, SAVE, STAGE, request
from smoke_rig_handoff_mcp import inventory, sha
from smoke_unity_draft_mcp import Client

DEPTH = "depth-body-front"
HEAD_DEPTH = "depth-head-front"
BACK_DEPTH = "depth-body-back"
TEXT = "Фронтальный вид тела: сохрани позу и контур. Объём в плавных градациях серого на чёрном фоне."
STYLE = (
    Path(__file__).resolve().parents[2] /
    "app/docs/skills/aetherflow-ai-depth-maps/references/depth-style-example.png"
)
STYLE_SHA = "579b7d25ec8f05fa036417cfe32ddac928017673f0a8861fee7b7669ab302adb"


def records(client, scope):
    result = request(client, CONTEXT, scope | {"purpose": "depth"})
    assert result["purpose"] == "depth" and not result["generationDispatched"]
    assert result["bundledStyleId"] == "aetherflow-ai-depth-maps/references/depth-style-example.png"
    assert len(result["targets"]) == 8
    return {entry["slotId"]: entry for entry in result["targets"]}


def run(binary, parent):
    alpha, beta = parent / "A", parent / "B"
    ax, ar, av, alt = fixture(alpha, "project-DepthViewsA1", (34,52,61))
    bx, br, bv, _ = fixture(beta, "project-DepthViewsB1", (34,52,61))
    scope = dict(projectId=ax["projectId"], id=CHAR, expectedRevision=REVISION,
                 expectedSourceSha256s=ax["expectedSourceSha256s"])
    bscope = scope | {"projectId":bx["projectId"]}
    before = inventory(alpha)
    assert sha(STYLE.read_bytes()) == STYLE_SHA
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        meta = {r["name"]:r for r in a.rpc("tools/list")["tools"]}
        assert meta[CONTEXT]["inputSchema"]["properties"]["purpose"]["enum"] == ["color", "depth", "texture-reference"]
        assert a.call("guided_workflow_get", {"id":CHAR})["manualDepthPromptContext"]["purpose"] == "depth"
        request(a, CONTEXT, scope | {"purpose":"texture"}, "Invalid exact native view")
        request(b, CONTEXT, scope | {"purpose":"depth"}, "does not match this session")
        first = records(a, scope)
        assert all(x["state"] == "missing-paired-color" and x["blocked"]
                   and x["lineageHash"] is None and not x["references"] for x in first.values())
        assert inventory(alpha) == before

        # A same-part but different face cannot be chosen as a fallback.
        request(a, STAGE, ax | {"slot": BACK})
        scope["expectedRevision"] += 1
        only_back = records(a, scope)
        assert only_back[DEPTH]["state"] == "missing-paired-color"
        assert only_back[BACK_DEPTH]["state"] == "ready"
        seen = request(a, SAVE, scope | {"outputs": [
            dict(slotId=DEPTH, lineageHash=only_back[BACK_DEPTH]["lineageHash"], prompt=TEXT)]})
        assert seen["saved"] == 0 and seen["results"][0]["status"] == "missing-paired-color"

        front = request(a, STAGE, ax | {"expectedRevision":scope["expectedRevision"],
                                      "fileName":alt.name, "expectedSha256":sha(alt.read_bytes())})
        scope["expectedRevision"] += 1
        request(b, STAGE, bx | {"fileName":alt.name, "expectedSha256":sha(alt.read_bytes())})
        bscope["expectedRevision"] += 1
        targets = records(a, scope)
        match = targets[DEPTH]
        assert match["state"] == "ready" and not match["blocked"]
        assert match["references"] == [
            dict(role="pending-current-color-view", slotId=FRONT, sha256=front["artifact"]["sha256"],
                 mime="image/png", bytes=len(alt.read_bytes())),
            dict(role="depth-style-example", slotId=None, sha256=STYLE_SHA,
                 mime="image/png", bytes=STYLE.stat().st_size),
        ]
        foreign = records(b, bscope)[DEPTH]
        assert foreign["references"] == match["references"]
        assert foreign["lineageHash"] != match["lineageHash"]
        assert targets[HEAD_DEPTH]["state"] == "missing-paired-color"

        exact = dict(slotId=DEPTH, lineageHash=match["lineageHash"], prompt=TEXT)
        path = ar.parent / "production-files" / f'{front["artifact"]["sha256"]}.png'
        old_color = path.read_bytes()
        corruption = bytearray(old_color)
        corruption[-1] ^= 1
        path.write_bytes(corruption)
        unchanged = inventory(alpha)
        unverified = records(a, scope)
        assert unverified[DEPTH]["state"] == "unverified-paired-color"
        assert unverified[DEPTH]["lineageHash"] is None and not unverified[DEPTH]["references"]
        assert unverified[BACK_DEPTH]["state"] == "ready"
        refuse = request(a, SAVE, scope | {"outputs":[exact]})
        assert refuse["results"][0]["status"] == "unverified-paired-color"
        assert inventory(alpha) == unchanged
        path.write_bytes(old_color)

        original_color = request(a, CONTEXT, scope)
        head = next(row for row in original_color["targets"] if row["slotId"] == HEAD)
        assert len(original_color["targets"]) == 8 and all(
            row["purpose"] == "color" for row in original_color["targets"])
        change = request(a, SAVE, scope | {"outputs":[
            exact | {"lineageHash":foreign["lineageHash"]},
            exact | {"slotId":BACK_DEPTH},
            dict(slotId=HEAD, lineageHash=head["lineageHash"], prompt="Keep the exact shaped original front head reference."),
        ]})
        assert [out["status"] for out in change["results"]] == ["stale-lineage","stale-lineage","saved"]
        scope["expectedRevision"] = change["workflowRevision"]
        save = request(a, SAVE, scope | {"outputs":[exact]})
        assert save["saved"] == 1 and not save["stageAdvanced"] and not save["generationDispatched"]
        scope["expectedRevision"] = save["workflowRevision"]
        route_before_restart = ar.read_bytes()
        b_before = inventory(beta)

    with Client(binary, alpha) as a:
        current = records(a, scope)
        assert current[DEPTH]["savedPrompt"] == TEXT and current[DEPTH]["state"] == "already-saved"
        assert not current[DEPTH]["blocked"]
        assert current[BACK_DEPTH]["savedPrompt"] is None
        retry = request(a, SAVE, scope | {"outputs":[exact | {"prompt": TEXT + " Другой вариант."}]})
        assert retry["results"][0]["status"] == "already-saved"
        assert ar.read_bytes() == route_before_restart
        import json
        route = json.loads(route_before_restart)
        assert route["completed"] == 1 and sorted(route["items"]) == sorted([FRONT, BACK])
        assert len(route["manual_view_prompts"]) == 2
        assert path.read_bytes() == old_color
        assert inventory(beta) == b_before
    print("Real stdio: paired depth prompt after restart; style bytes match, wrong face/project and tampered pair blocked; no output, approval or progression.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--scratch", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="depth-prompt-qa-", dir=args.scratch) as root:
        run(args.binary.resolve(), Path(root))
