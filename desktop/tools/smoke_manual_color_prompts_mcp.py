#!/usr/bin/env python3
"""Exercise local manual prompt context, lineage and persistence over real stdio."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import tempfile

from smoke_color_view_mcp import BACK, CHAR, FRONT, REVISION, fixture
from smoke_rig_handoff_mcp import emit, inventory, sha
from smoke_unity_draft_mcp import Client

CONTEXT = "guided_manual_image_prompts_context"
SAVE = "guided_manual_image_prompts_save"
STAGE = "guided_color_view_stage"
HEAD = "reference-head-front"
HEAD_LEFT = "reference-head-left"
LEFT = "reference-body-left"
RIGHT = "reference-body-right"
TEXT = "Один ортографический вид со спины. Сохрани силуэт, пояс и цвет ткани по исходному арту."
SECOND = "A single left orthographic view with the supplied silhouette and cloth seam kept legible."


def request(client, tool, args, fails=None):
    raw = client.rpc("tools/call", {"name":tool, "arguments":args})
    out = json.loads(raw["content"][0]["text"])
    assert raw["isError"] == bool(fails) and out["ok"] != bool(fails), out
    if fails:
        assert fails in out["error"]["message"], out
        return None
    if tool != STAGE:
        encoded = json.dumps(out)
        assert not any(part in encoded for part in ('production-files', 'Source 0.png', '"path"', 'fileName')), out
    return out["data"]


def run(binary, parent):
    alpha, beta = parent / "A", parent / "B"
    ax, ar, av, _ = fixture(alpha, "project-PromptViews1", (34,52,61))
    _, br, _, _ = fixture(beta, "project-PromptViews2", (34,52,61))
    scope = dict(projectId=ax["projectId"], id=CHAR, expectedRevision=REVISION,
                 expectedSourceSha256s=ax["expectedSourceSha256s"])
    b_before = inventory(beta)
    before = inventory(alpha)
    initial_route = ar.read_bytes()
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        meta = {r["name"]:r for r in a.rpc("tools/list")["tools"]}
        assert meta[CONTEXT]["annotations"]["readOnlyHint"]
        assert not meta[SAVE]["annotations"]["readOnlyHint"]
        assert a.call("guided_workflow_get", {"id":CHAR})["manualColorPromptContext"]["contextTool"] == CONTEXT
        result = request(a, CONTEXT, scope)
        assert not result["generationDispatched"] and result["stage"] == "views"
        cards = {r["slotId"]:r for r in result["targets"]}
        assert len(cards)==8 and all(c["state"]=="ready" for c in cards.values())
        back = cards[BACK]
        assert back["part"]=="body" and back["view"]=="back"
        assert [x["sha256"] for x in back["references"]] == scope["expectedSourceSha256s"]
        assert {x["role"] for x in back["references"]} == {"original-source-art"}
        assert {x["mime"] for x in back["references"]} == {"image/png"}
        request(b, CONTEXT, scope, "does not match this session")
        request(a, CONTEXT, scope|{"id":"character-ZZZZZZ"}, "Character not found")
        request(a, CONTEXT, scope|{"expectedRevision":REVISION-1}, "revision changed")
        request(a, CONTEXT, scope|{"expectedSourceSha256s": list(reversed(scope["expectedSourceSha256s"]))},
                "source binding changed")
        assert inventory(alpha)==before and inventory(beta)==b_before
        source = ar.parent / "references" / (scope["expectedSourceSha256s"][0]+".png")
        src_backup = source.read_bytes()
        modified = bytearray(src_backup)
        modified[-1] ^= 1
        source.write_bytes(modified)
        request(a, CONTEXT, scope, "checksum changed")
        request(a, SAVE, scope|{"outputs":[dict(slotId=BACK,lineageHash=back["lineageHash"],prompt=TEXT)]},
                "checksum changed")
        source.write_bytes(src_backup)
        assert ar.read_bytes()==initial_route

        foreign_context = request(b, CONTEXT, scope|{"projectId":"project-PromptViews2"})
        foreign_back = next(x for x in foreign_context["targets"] if x["slotId"]==BACK)
        assert foreign_back["lineageHash"]!=back["lineageHash"]
        out = lambda slot, text: dict(slotId=slot,lineageHash=cards[slot]["lineageHash"],prompt=text)
        original = out(BACK,TEXT)
        args = scope|{"outputs":[original, out(BACK,SECOND), out(HEAD,SECOND),
              out(LEFT,"mcp__call imagegen {not a plain prompt}"), out(RIGHT,SECOND)|{"lineageHash":foreign_back["lineageHash"]},
              {"slotId":"texture-reference-0-front","lineageHash":back["lineageHash"],"prompt":SECOND}]}
        change = request(a, SAVE, args)
        assert change["saved"]==2 and change["remaining"]==4 and change["workflowRevision"]==REVISION+1
        assert not change["stageAdvanced"] and not change["generationDispatched"]
        assert [x["status"] for x in change["results"]]==["saved","duplicate","saved","invalid","stale-lineage","stale-or-owner-mismatch"]
        assert change["results"][-1]["slotId"] is None
        after = json.loads(ar.read_bytes())
        assert not after["items"] and after["completed"]==1 and after["source"]==scope["expectedSourceSha256s"]
        request(a, SAVE, args, "revision changed")

    v1 = scope|{"expectedRevision":REVISION+1}
    with Client(binary, alpha) as a:
        result = request(a, CONTEXT, v1)
        cards = {r["slotId"]:r for r in result["targets"]}
        assert cards[BACK]["savedPrompt"] == TEXT and cards[HEAD]["savedPrompt"]==SECOND
        unchanged = ar.read_bytes()
        retry = request(a, SAVE, v1|{"outputs":[original | {"prompt":SECOND}]})
        assert retry["saved"]==0 and retry["results"][0]["status"]=="already-saved" and ar.read_bytes()==unchanged
        request(a, STAGE, ax|{"expectedRevision":REVISION+1})
        v2 = scope|{"expectedRevision":REVISION+2}
        result = request(a, CONTEXT, v2)
        cards = {r["slotId"]:r for r in result["targets"]}
        assert cards[FRONT]["state"]=="occupied"
        assert cards[BACK]["state"]=="ready" and cards[BACK]["savedPrompt"] is None
        refs = cards[BACK]["references"]
        assert refs[-1]["role"]=="pending-canonical-color-anchor" and refs[-1]["sha256"]==sha(av.read_bytes())
        assert refs[-1]["slotId"]==FRONT and cards[HEAD]["savedPrompt"]==SECOND
        unchanged = ar.read_bytes()
        stale = request(a,SAVE,v2|{"outputs":[original, out(FRONT,SECOND)]})
        assert [x["status"] for x in stale["results"]]==["stale-lineage","occupied"]
        assert ar.read_bytes()==unchanged

        # Same route revision across two independent stdio processes:
        # only one call may commit. The losing row is not silently saved.
        with Client(binary, alpha) as other, ThreadPoolExecutor(2) as pool:
            calls = [pool.submit(c.rpc, "tools/call", {"name":SAVE, "arguments":v2|{"outputs":[o]}})
                     for c,o in ((a,out(BACK,SECOND)), (other,out(HEAD_LEFT,SECOND)))]
            replies = [f.result() for f in calls]
        assert sum(not row["isError"] for row in replies)==1, replies
        state = json.loads(ar.read_bytes())
        assert state["revision"]==REVISION+3 and state["completed"]==1 and list(state["items"])==[FRONT]
        assert state["manual_view_prompts"][BACK][0]["prompt"]==TEXT
        assert state["manual_view_prompts"][HEAD][0]["prompt"]==SECOND
        assert len(state["manual_view_prompts"][BACK])+(HEAD_LEFT in state["manual_view_prompts"])==2
        insist = request(a,CONTEXT,scope|{"expectedRevision":state["revision"]})
        assert all(not x["blocked"] or x["slotId"]==FRONT for x in insist["targets"])
    assert inventory(beta)==b_before and json.loads(br.read_bytes())["revision"]==REVISION
    print("Real stdio: verified PNG source and exact pending anchor, partial save and replay, restart, source corruption, lineage mismatch, one atomic concurrent writer, no image generation or approval.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary",type=Path)
    parser.add_argument("--scratch",type=Path)
    a=parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="manual-color-prompts-qa-",dir=a.scratch) as out:
        run(a.binary.resolve(),Path(out))


if __name__=="__main__":
    main()
