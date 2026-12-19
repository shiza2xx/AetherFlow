#!/usr/bin/env python3
"""Check exact task-to-character links in two disposable native projects."""
import argparse
from pathlib import Path
import tempfile

from smoke_gallery_import_mcp import emit
from smoke_unity_draft_mcp import Client, snapshot


def fixture(root, suffix, name, cards):
    project = f"project-TaskLink{suffix}123"
    emit(root / "aetherflow-project.json", dict(format=1, id=project, name=name))
    entries = []
    for key, title in cards:
        path = root / "characters" / key
        path.mkdir(parents=True)
        emit(path / "review.json", dict(format=1, review=dict(current=None, candidate=None, previous=None)))
        entries.append(dict(id=key, name=title, stage="references", references=[], exported=None))
    emit(root / "characters.json", dict(format=1, catalog=dict(active=entries[0]["id"], entries=entries)))
    return project


def run(binary, parent):
    alpha, beta = parent / "alpha", parent / "beta"
    decoy, target, second = "character-Decoy1", "character-Alpha1", "character-Beta01"
    pa = fixture(alpha, "A", "Northern Workshop", [(decoy, "Aster"), (target, "Aster")])
    pb = fixture(beta, "B", "Southern Workshop", [(second, "Juniper")])
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        tool = next(t for t in a.rpc("tools/list")["tools"] if t["name"] == "task_link_character")
        assert not tool["annotations"]["readOnlyHint"]
        assert "plan_start" in {t["name"] for t in a.rpc("tools/list")["tools"]}
        before_a, before_b = snapshot(alpha), snapshot(beta)
        b.call("plan_start", dict(projectId=pa, id="1", kind="plan", intent="asset",
                                  mode="resume", taskId="2", assetJobId="job-unbound",
                                  expectedRevision=0), fail="project does not match")
        assert snapshot(alpha) == before_a and snapshot(beta) == before_b
        gate = a.call("task_create", {"name": "Approve source"})
        task = a.call("task_create", {"name": "Fit outfit", "data": {
            "description": "Open the saved route for the correct card.",
            "dependencies": [gate["id"]], "progress": 37,
            "checklist": [{"name": "Keep notes", "completed": True}],
        }})
        other = b.call("task_create", {"name": "Fit outfit"})
        args = dict(projectId=pa, id=task["id"], expectedRevision=task["revision"], characterId=target)
        a.call("task_link_character", args, fail="dependency first")
        complete = a.call("task_update", dict(id=gate["id"], expectedRevision=task["revision"], status="Done"))
        a.call("task_link_character", args, fail="plan changed")
        args["expectedRevision"] = complete["revision"]
        old_a, old_b = snapshot(alpha), snapshot(beta)
        b.call("task_link_character", args, fail="project does not match")
        b.call("task_link_character", args | {"projectId": pb, "expectedRevision": other["revision"]},
               fail="not found in this project")
        a.call("task_link_character", args | {"characterId": second}, fail="exists in this project")
        a.call("task_link_character", args | {"characterId": "Aster"}, fail="exact character card ID")
        a.call("task_link_character", args | {"characterId": True}, fail="exact character ID")
        assert snapshot(alpha) == old_a and snapshot(beta) == old_b
        linked = a.call("task_link_character", args)
        assert linked["data"] == task["data"] | {"characterId": target}
        a.call("task_link_character", args | {"characterId": decoy}, fail="plan changed")
        args["expectedRevision"] = linked["revision"]
        assert a.call("task_link_character", args) == linked
        assert {k: v for k, v in snapshot(alpha).items() if k != "plan.json"} == {
            k: v for k, v in old_a.items() if k != "plan.json"
        }
        assert snapshot(beta) == old_b
        span = b.call("task_link_character", dict(projectId=pb, id=other["id"],
                      expectedRevision=other["revision"], characterId=second))
        assert span["data"]["characterId"] == second
        blocked = a.call("task_create", {"name": "Blocked fit", "data": {"dependencies": [task["id"]]}})
        closed = a.call("task_create", {"name": "Closed fit", "data": {"status": "Cancelled"}})
        archived = a.call("task_create", {"name": "Archived fit", "data": {"archived": True}})
        for row, reason in [(blocked, "dependency first"), (closed, "closed tasks"), (archived, "archived tasks")]:
            a.call("task_link_character", args | {"id": row["id"], "expectedRevision": archived["revision"]},
                   fail=reason)
        done = a.call("task_update", dict(id=gate["id"], expectedRevision=archived["revision"], status="Done"))
        a.call("task_link_character", args | {"id": gate["id"], "expectedRevision": done["revision"]},
               fail="closed tasks")
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        req = dict(kind="task", id=task["id"])
        ctx = a.call("plan_get_context", req)
        assert ctx["target"]["data"]["characterId"] == target and ctx["productionBlocker"] is None
        assert a.call("plan_get_context", dict(kind="task", id=blocked["id"]))["productionBlocker"]
        assert not b.call("plan_get_context", req)["found"]
        assert b.call("plan_get_context", dict(kind="task", id=other["id"]))["target"] == span
        cleared = a.call("task_link_character", args | {
            "expectedRevision": ctx["target"]["revision"], "characterId": None})
        assert cleared["data"]["characterId"] is None
        a.call("task_link_character", args | {"expectedRevision": cleared["revision"]})
    print("PASS: exact existing task-card links, two projects, persistence, no implicit writes to cards, stale and blocked actions rejected.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("--fixture", type=Path)
    args = cli.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.fixture:
        run(binary, args.fixture.resolve())
    else:
        with tempfile.TemporaryDirectory() as tmp:
            run(binary, Path(tmp))
