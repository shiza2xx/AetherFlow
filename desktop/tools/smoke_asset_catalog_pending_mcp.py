#!/usr/bin/env python3
"""Check the real local MCP proposal boundary using disposable synthetic projects."""
from concurrent.futures import ThreadPoolExecutor
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import sys
import tempfile
from uuid import UUID

from smoke_project_mcp import png
from smoke_unity_draft_mcp import Client, snapshot

TOOL = "asset_job_catalog_submit"
INDEX = "asset-studio-jobs.json"
PA = "project-CatalogTest1"
PB = "project-CatalogTest2"
A = "asset-studio-job-Composite001"
B = "asset-studio-job-Independent1"
C = "asset-studio-job-Source000001"
WALL = "c499d84a-7aa4-473e-abe4-1777bb3fe8ae"
WINDOW = "d1dd35c2-9700-40cc-be91-79b3c202a0e7"


def emit(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")


def fixture(root, pid):
    root.mkdir()
    emit(root / "aetherflow-project.json", dict(format=1, id=pid, name="Synthetic catalog"))
    temp_png = root / "temp.png"
    png(temp_png, (48, 65, 81))
    raw = temp_png.read_bytes()
    temp_png.unlink()
    sha = hashlib.sha256(raw).hexdigest()
    drafts = []
    for job, mode in ((A, "composite"), (B, "prop-set"), (C, "composite")):
        row = dict(id=job, workflowId=job.replace("job", "workflow"), name=job, mode=mode,
                   imageGenerationMode="manual", target="Одна цельная стена и отдельное окно",
                   source=dict(image=dict(name="Original", sha256=sha, extension="png"),
                               previewSha256=sha))
        if job != C:
            row["stage"] = "composition"
        folder = root / "asset-studio-sources" / job / sha
        folder.mkdir(parents=True)
        for f in ("original.png", "preview.png"):
            (folder / f).write_bytes(raw)
        drafts.append(row)
    emit(root / INDEX, dict(format=1, drafts=drafts))
    return root / "asset-studio-sources" / A / sha / "original.png"


def with_plan(root):
    path = root / INDEX
    doc = json.loads(path.read_text())
    row = doc["drafts"][0]
    source = row["source"]
    sha = source["image"]["sha256"]
    fields = dict(schemaVersion=1, ownerKind="assetJob", ownerId=row["id"],
                  workflowId=row["workflowId"], ownerName=row["name"], mode=row["mode"],
                  imageGenerationMode=row["imageGenerationMode"], userGoal=row["target"],
                  inclusions=[], exclusions=[], dimensions="", crop=None, source=source)
    lineage = hashlib.sha256(json.dumps(fields, ensure_ascii=False,
                                        separators=(",", ":")).encode()).hexdigest()
    folder = root / "asset-studio-reference-inputs" / A / lineage
    folder.mkdir(parents=True)
    (folder / "source-1.png").write_bytes(
        (root / "asset-studio-sources" / A / sha / "original.png").read_bytes()
    )
    prompt = b"Synthetic local plan request"
    (folder / "request.md").write_bytes(prompt)
    sections = ["User goals", "Visible evidence", "Assumptions for hidden parts",
                "Modular parts and placements", "Proportions and materials",
                "Storey count, attic, dormers and gables", "Complete hidden exterior",
                "Reuse under current policy", "Props", "Validation landmarks"]
    markdown = ("# Synthetic plan\n\n" + "".join(
        f"## {title}\n- Assumption: the rear of the wall is not visible.\n\n" for title in sections
    )).encode()
    digest = hashlib.sha256(markdown).hexdigest()
    plan = root / "asset-studio-reference-plans" / A / lineage / f"{digest}.md"
    plan.parent.mkdir(parents=True)
    plan.write_bytes(markdown)
    row["referencePlan"] = dict(enabled=True,
        inputs=dict(lineage=lineage, extension="png", sourceSha256=sha,
                    promptSha256=hashlib.sha256(prompt).hexdigest()),
        versions=[dict(lineage=lineage, digest=digest)])
    emit(path, doc)
    return plan, folder / "request.md"


def check_plan(binary, root):
    fixture(root, PA)
    plan, package = with_plan(root)
    with Client(binary, root) as a:
        state = get(a)
        assert state["job"]["compositionPlanInput"], state["job"]["referencePlan"]
        payload = request(state, items=[dict(name="Window", route="module", viewType="window")])
        manifest = (root / INDEX).read_bytes()
        markdown = plan.read_bytes()
        plan.write_bytes(markdown + b"Changed")
        a.call(TOOL, payload, fail="SHA-256")
        plan.write_bytes(markdown)
        prompt = package.read_bytes()
        package.write_bytes(b"Changed")
        a.call(TOOL, payload, fail="reference plan input was changed")
        package.write_bytes(prompt)
        assert (root / INDEX).read_bytes() == manifest
        pending(a.call(TOOL, payload), 0)


def get(c, job=A, pid=PA):
    return c.call("asset_job_get", dict(projectId=pid, id=job))


def request(state, **body):
    return dict(projectId=state["projectId"], id=state["job"]["id"],
                expectedRevision=state["workflow"]["revision"],
                expectedJobRevision=state["job"]["revision"]) | body


def pending(state, count):
    assert state["job"]["stage"] == "composition"
    assert state["job"]["catalogStatus"] == "pending"
    assert not state["startsGeneration"]
    flow = state["workflow"]
    assert flow["catalogProposalCurrent"]
    assert flow["items"] == flow["instances"] == []
    assert len(flow["catalogProposal"]["instances"]) == count
    return flow["catalogProposal"]


def run(binary, temp):
    alpha, beta = temp/"a", temp/"b"
    original = fixture(alpha, PA)
    fixture(beta, PB)
    foreign = snapshot(beta)
    wall = dict(id=WALL, name=" Цельная стена ", route="module", viewType="wall",
                dimensions=[3.5, 2, 0.3], views=["front"])
    window = dict(id=WINDOW, name="Окно", route="module", viewType="window")
    transform = dict(position=[1.25, 0, -0.5], rotation=[0, 0.2, 0], scale=[1, 1, 1])
    placements = [dict(masterItemId=WALL, transform=transform, placementConfidence="inferred",
                       placementEvidence="Видим переднюю плоскость"),
                  dict(masterItemId=WALL, transform=transform | {"position": [3.5, 0, 0]}),
                  dict(masterItemId=WINDOW, transform=transform | {"position": [1.25, 1.5, -0.5]})]
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        tools = {t["name"]: t for t in a.rpc("tools/list")["tools"]}
        tool = tools[TOOL]
        assert not tool["annotations"]["readOnlyHint"]
        assert "expectedRevision" in tool["inputSchema"]["required"]
        assert "accept" not in tool["inputSchema"]["properties"]
        before = get(a)
        payload = request(before, items=[wall, window], instances=placements,
                          assumptions=["Правая сторона не видна"])
        untouched = snapshot(alpha)
        b.call(TOOL, payload, fail="project does not match")
        a.call(TOOL, request(get(a, C), items=[wall]), fail="continue to composition")
        a.call(TOOL, payload | {"expectedJobRevision": 0}, fail="stale")
        a.call(TOOL, payload | {"items": [wall, wall]}, fail="duplicate")
        a.call(TOOL, payload | {"items": [wall | {"views": ["front", "top"]}]},
               fail="view roles")
        a.call(TOOL, payload | {"items": [wall]}, fail="reference an item")
        a.call(TOOL, payload | {"instances": [placements[0] | {"placementEvidence": ""}]},
               fail="placement evidence")
        a.call(TOOL, payload | {"instances": [placements[0] | {
            "transform": transform | {"scale": [1, 0, 1]}}]}, fail="transform")
        a.call(TOOL, payload | {"accept": True}, fail="unknown argument")
        assert snapshot(alpha) == untouched and snapshot(beta) == foreign
        old = original.read_bytes()
        original.write_bytes(b"tampered")
        a.call(TOOL, payload, fail="SHA-256")
        original.write_bytes(old)
        assert snapshot(alpha) == untouched

        result = a.call(TOOL, payload)
        proposal = pending(result, 3)
        assert proposal["assumptions"] == payload["assumptions"]
        assert [i["views"] for i in proposal["items"]] == [["front", "side"]] * 2
        assert proposal["items"][0]["name"] == wall["name"].strip()
        assert proposal["items"][0]["dimensions"] == wall["dimensions"]
        for item, expected in zip(proposal["instances"], placements):
            assert UUID(item["id"]).version == 4
            assert {k: v for k, v in item.items() if k != "id"} == expected
        assert get(a) == result
        assert result["workflow"]["revision"] != before["workflow"]["revision"]
        assert result["job"]["revision"] != before["job"]["revision"]
        a.call(TOOL, payload, fail="stale")
        a.call(TOOL, request(get(a, B), items=[wall]), fail="belongs to another job")
        assert [k for k, v in snapshot(alpha).items() if v != untouched.get(k)] == [INDEX]

    with Client(binary, alpha) as a:
        assert get(a) == result
        saved = deepcopy(result)
        prop = a.call(TOOL, request(get(a, B), items=[
            dict(name="Бочка", route="shared-prop"), dict(name="Папоротник", route="foliage")
        ]))
        prop_items = pending(prop, 0)["items"]
        assert [i["views"] for i in prop_items] == [["front"], ["front", "back", "side", "top"]]
        assert all(UUID(i["id"]).version == 4 for i in prop_items)
        assert get(a) == saved
        # A proposed master is not a live/accepted master. Omitted placements
        # preserve the (empty) active list, not the previous pending payload.
        empty = a.call(TOOL, request(saved, items=[wall, window]))
        assert pending(empty, 0)["assumptions"] == payload["assumptions"]
        empty2 = a.call(TOOL, request(empty, items=[wall, window], instances=[]))
        assert not pending(empty2, 0)["instances"]
        # Change only the Composition basis as a pre-existing edit would do.
        path = alpha / INDEX
        doc = json.loads(path.read_text())
        doc["drafts"][0]["target"] = "Новое ТЗ"
        emit(path, doc)
        changed = get(a)
        assert not changed["workflow"]["catalogProposalCurrent"]
        assert changed["workflow"]["catalogProposal"] == empty2["workflow"]["catalogProposal"]
        a.call(TOOL, request(empty2, items=[wall]), fail="stale")
        same = request(changed, items=[wall, window], instances=placements)

    def try_write():
        with Client(binary, alpha) as client:
            response = client.rpc("tools/call", {"name": TOOL, "arguments": same})
            return response["isError"], response["content"][0]["text"]

    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(lambda _: try_write(), range(2)))
    assert sorted(error for error, _ in results) == [False, True], results
    error = next(text for failed, text in results if failed)
    assert "stale" in error or "Cannot lock" in error, error
    with Client(binary, alpha) as a:
        a.call(TOOL, same, fail="stale")
        assert "assumptions" not in pending(get(a), 3), "stale assumptions must not transfer"
        assert get(a, B) == prop
    assert snapshot(beta) == foreign


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="asset-catalog-mcp-") as name:
        binary = Path(sys.argv[1]).resolve()
        run(binary, Path(name))
        check_plan(binary, Path(name) / "checked-plan")
    print("PASS pending catalog: scope/revisions, wall reuse, empty placements, restart, source integrity, concurrent writers, no acceptance.")
