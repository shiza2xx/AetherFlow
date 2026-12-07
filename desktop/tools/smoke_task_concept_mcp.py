#!/usr/bin/env python3
"""Exercise scoped Planner → Gallery links through the shipped MCP binary."""
import argparse
import json
from pathlib import Path
import tempfile

from smoke_gallery_import_mcp import emit
from smoke_project_mcp import png
from smoke_task_production_mcp import fixture
from smoke_unity_draft_mcp import Client, snapshot

TARGET = "concept-SameName0002"
DECOY = "concept-SameName0001"
ARCHIVED = "concept-SameName0003"
FOREIGN = "concept-SameName0004"


def configure_gallery(root, rows):
    emit(root / "gallery.json", dict(version=1, gallery=dict(concepts=[
        dict(id=cid, name="Gate study", description=label, archived=archived,
             images=[], revision=1, character_id=None)
        for cid, label, archived in rows
    ])))
    inbox = root / "gallery-inbox"
    inbox.mkdir()
    return inbox


def archive_for_test(root, cid, *, remove=False):
    """Simulate another local view archiving/removing the exact concept."""
    path = root / "gallery.json"
    value = json.loads(path.read_bytes())
    rows = value["gallery"]["concepts"]
    concept = next(row for row in rows if row["id"] == cid)
    if remove:
        rows.remove(concept)
    else:
        concept["archived"] = not concept["archived"]
        concept["revision"] += 1
    tmp = path.with_suffix(".tmp")
    emit(tmp, value)
    tmp.replace(path)


def run(binary, parent):
    alpha, beta = parent / "alpha", parent / "beta"
    card = "character-Alpha1"
    pa = fixture(alpha, "A", "Northern Workshop", [(card, "Aster")])
    pb = fixture(beta, "B", "Southern Workshop", [("character-Beta01", "Juniper")])
    inbox = configure_gallery(alpha, [(DECOY,"First concept: red decoy",False),
                                      (TARGET,"Second concept: blue target",False),
                                      (ARCHIVED,"Do not select: archived",True)])
    configure_gallery(beta, [(FOREIGN,"Independent project concept",False)])
    png(inbox / "red.png", (122, 34, 27))
    png(inbox / "blue.png", (22, 72, 131))
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        tools = {t["name"]: t for t in a.rpc("tools/list")["tools"]}
        assert not tools["task_link_concept"]["annotations"]["readOnlyHint"]
        assert "plan_start" not in tools
        for cid, file in [(DECOY, "red.png"), (TARGET, "blue.png")]:
            a.call("gallery_import", dict(projectId=pa, conceptId=cid, expectedRevision=1, files=[file]))
        gate = a.call("task_create", {"name":"Approve reference"})
        task = a.call("task_create", {"name":"Fit outfit", "data":{
            "description":"Preserve the exact source for the saved route.",
            "progress":37,
            "checklist":[{"name":"Keep notes", "completed":True}],
        }})
        linked_card = a.call("task_link_character", dict(
            projectId=pa,id=task["id"],expectedRevision=task["revision"],characterId=card))
        # References can be organized even while a production dependency is blocked.
        task = a.call("task_update", dict(id=task["id"], expectedRevision=linked_card["revision"],
                                          data=dict(dependencies=[gate["id"]])))
        other = b.call("task_create", {"name":"Fit outfit"})
        args = dict(projectId=pa,id=task["id"],expectedRevision=task["revision"],conceptId=TARGET)
        read = dict(kind="task", id=task["id"])
        sa, sb = snapshot(alpha), snapshot(beta)
        b.call("task_link_concept", args, fail="project does not match")
        b.call("task_link_concept", args | {"projectId":pb,"expectedRevision":other["revision"]}, fail="not found")
        for value, error in [(FOREIGN,"exists in this project"),(ARCHIVED,"archived"),
                             ("Gate study","exact Gallery concept ID"),(True,"exact Gallery concept ID")]:
            a.call("task_link_concept", args | {"conceptId":value}, fail=error)
        assert snapshot(alpha)==sa and snapshot(beta)==sb
        linked = a.call("task_link_concept", args)
        assert linked["data"] == task["data"] | {"conceptId":TARGET}
        a.call("task_link_concept", args | {"conceptId":DECOY}, fail="plan changed")
        current = args | {"expectedRevision":linked["revision"]}
        assert a.call("task_link_concept", current) == linked
        assert {k:v for k,v in snapshot(alpha).items() if k != "plan.json"} == {
            k:v for k,v in sa.items() if k != "plan.json"
        }
        assert snapshot(beta)==sb
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        context = a.call("plan_get_context", read)
        assert context["target"] == linked and context["productionBlocker"]
        assert context["conceptLink"] == dict(state="active",id=TARGET,name="Gate study",revision=2)
        assert not b.call("plan_get_context", read)["found"]
        archive_for_test(alpha,TARGET)
        assert a.call("plan_get_context",read)["conceptLink"]["state"] == "archived"
        a.call("task_link_concept", current, fail="archived")
        archive_for_test(alpha,TARGET)
        original = (alpha/"gallery.json").read_bytes()
        archive_for_test(alpha,TARGET,remove=True)
        assert a.call("plan_get_context",read)["conceptLink"] == dict(state="missing",id=TARGET)
        assert a.call("plan_get_context",read)["target"] == linked
        (alpha/"gallery.json").write_bytes(original)
        # Clear for the separate real UI test; it will choose by ID again.
        cleared = a.call("task_link_concept", current | {"conceptId":None})
        assert cleared["data"] == task["data"]
        assert snapshot(beta)==sb
    print("PASS: stdio links exact same-name concepts, rejects foreign/archived/stale inputs, persists across restart, reports missing and preserves unrelated data.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("--fixture", type=Path)
    args = cli.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.fixture:
        run(binary,args.fixture.resolve())
    else:
        with tempfile.TemporaryDirectory() as tmp:
            run(binary,Path(tmp))
