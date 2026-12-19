#!/usr/bin/env python3
"""Exercise native Asset Studio draft creation and reopening over real MCP stdio."""
import argparse
import json
from pathlib import Path
import tempfile

from smoke_asset_job_queries import emit, snapshot
from smoke_unity_draft_mcp import Client

INDEX = "asset-studio-jobs.json"


def run(binary, temp):
    alpha, beta = temp / "alpha", temp / "beta"
    pa, pb = "project-AssetStudio1", "project-AssetStudio2"
    for root, pid in ((alpha, pa), (beta, pb)):
        root.mkdir()
        emit(root / "aetherflow-project.json", dict(format=1, id=pid, name="Asset Studio"))
    ref = dict(concept_id="concept-Reference123", concept_name="Reference", concept_revision=1,
               image=dict(name="Original", sha256="d" * 64, extension="png"), preview_sha256="e" * 64)
    old = dict(id="prop-job-Existing1234", title="Existing manual job", goal="Keep original",
               reference=ref, baseline_sha256="a" * 64)
    asset = "asset-Abc123"
    emit(alpha / "assets.json", dict(format=1, catalog=dict(active=asset, entries=[
        dict(id=asset, name="Existing card", kind="prop", approved=None,
             gallery_references=[ref], prop_jobs=[old])
    ])))
    card = alpha / "assets" / asset
    card.mkdir(parents=True)
    emit(card / "review.json", dict(format=1, review=dict(
        current=dict(id=old["baseline_sha256"], name="Existing.glb"), candidate=None, previous=None)))
    create = dict(projectId=pa, name="  Старая арка  ", target="  Каменный вход\nСохранить две колонны  ",
                  mode="composite", imageGenerationMode="manual")

    def get_for(project, doc):
        return dict(projectId=project, id=doc["job"]["id"])

    def options(project, mode, **kwargs):
        return dict(projectId=project, mode=mode) | kwargs

    original = snapshot(alpha)
    beta_original = snapshot(beta)
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        tools = {t["name"]: t["annotations"] for t in a.rpc("tools/list")["tools"]}
        assert tools["asset_job_get"]["readOnlyHint"] and tools["asset_job_list"]["readOnlyHint"]
        assert not tools["asset_job_create"]["readOnlyHint"]
        assert not tools["asset_job_catalog_submit"]["readOnlyHint"]
        assert not tools["asset_job_model_import"]["readOnlyHint"]
        assert not tools["asset_job_export"]["readOnlyHint"]
        denied = b.rpc("tools/call", {"name": "asset_job_export", "arguments":
                      dict(projectId=pa, id=old["id"], expectedRevision=0)})
        assert denied["isError"], denied
        assert snapshot(alpha) == original and snapshot(beta) == beta_original
        assert a.call("asset_job_list", options(pa, "composite"))["jobs"] == []
        assert not (alpha / INDEX).exists()
        manual_list = a.call("asset_job_list", {"projectId": pa})
        assert [x["id"] for x in manual_list["jobs"]] == [old["id"]]
        manual_args = dict(projectId=pa, id=old["id"], assetId=asset)
        manual_view = a.call("asset_job_get", manual_args)
        assert manual_view["contract"] == "native_manual_prop_v1"

        b.call("asset_job_create", create, fail="project does not match")
        a.call("asset_job_create", create | {"sourcePath": "/tmp/source.png"}, fail="unknown argument")
        a.call("asset_job_create", create | {"mode": "native-prop"}, fail="invalid asset studio")
        a.call("asset_job_create", create | {"target": " "}, fail="target brief")
        a.call("asset_job_create", create | {"target": "x" * 4001}, fail="target brief")
        a.call("asset_job_create", create | {"name": "a\nb"}, fail="name")
        assert snapshot(alpha) == original and snapshot(beta) == beta_original

        c = a.call("asset_job_create", create)
        assert c["contract"] == "native_asset_studio_draft_v1"
        assert c["job"]["name"] == "Старая арка"
        assert c["job"]["target"] == "Каменный вход\nСохранить две колонны"
        assert c["job"]["inclusions"] == c["job"]["exclusions"] == []
        assert c["job"]["dimensions"] == ""
        assert c["job"]["referencePlan"] == dict(enabled=False, status="off", inputLineage=None, accepted=None)
        assert c["job"]["imageGenerationMode"] == "manual"
        assert c["job"]["mode"] == "composite"
        assert c["job"]["stage"] == "source" and c["job"]["catalogStatus"] == "idle"
        assert c["job"]["sourceArtifactId"] is None and not c["sourceReady"] and not c["startsGeneration"]
        assert c["workflow"]["assetJobId"] == c["job"]["id"]
        assert c["workflow"]["id"] == c["job"]["workflowId"]
        assert c["workflow"]["stages"] == ["source", "composition", "images", "geometry", "assembly"]
        assert c["workflow"]["items"] == c["workflow"]["instances"] == []
        assert c["workflow"]["catalogProposal"] is None

        p = a.call("asset_job_create", dict(projectId=pa, name="Арка", target="Три отдельные детали", mode="prop-set"))
        assert p["job"]["imageGenerationMode"] == "codex" and not p["startsGeneration"]
        repeat_name = a.call("asset_job_create", create)
        assert c["job"]["id"] != repeat_name["job"]["id"] and c["job"]["workflowId"] != repeat_name["job"]["workflowId"]
        added = snapshot(alpha)
        assert {k for k in added if added[k] != original.get(k)} == {INDEX, ".asset-studio-jobs.lock"}
        assert snapshot(beta) == beta_original

        cpage = a.call("asset_job_list", options(pa, "composite", query="АРКА", limit=1))
        assert cpage["jobs"][0]["id"] == c["job"]["id"] and cpage["pagination"]["nextOffset"] == 1
        after = a.call("asset_job_list", options(pa, "composite", limit=1, offset=1))
        assert after["jobs"][0]["id"] == repeat_name["job"]["id"] and after["pagination"]["nextOffset"] is None
        assert a.call("asset_job_list", options(pa, "prop-set"))["jobs"][0]["id"] == p["job"]["id"]
        assert a.call("asset_job_list", {"projectId": pa}) == manual_list
        assert a.call("asset_job_get", manual_args) == manual_view
        assert a.call("asset_job_get", get_for(pa, c)) == c
        assert a.call("asset_job_get", get_for(pa, p)) == p
        a.call("asset_job_get", get_for(pa, c) | {"assetId": asset}, fail="manual prop assetId")
        a.call("asset_job_list", options(pa, "composite", assetId=asset), fail="manual prop assetId")
        b.call("asset_job_get", get_for(pa, c), fail="project does not match")
        b.call("asset_job_get", get_for(pb, c), fail="draft not found")
        assert b.call("asset_job_list", options(pb, "composite"))["jobs"] == []
        assert snapshot(alpha) == added and snapshot(beta) == beta_original

    with Client(binary, alpha) as a:
        assert a.call("asset_job_get", get_for(pa, c)) == c
        assert a.call("asset_job_get", get_for(pa, p)) == p
        store = alpha / INDEX
        saved = store.read_bytes()
        bad = json.loads(saved)
        bad["drafts"][0]["workflowId"] = bad["drafts"][1]["workflowId"]
        emit(store, bad)
        invalid = store.read_bytes()
        a.call("asset_job_get", get_for(pa, c), fail="invalid or duplicate")
        a.call("asset_job_create", create, fail="invalid or duplicate")
        assert store.read_bytes() == invalid
        store.write_bytes(saved)
        assert a.call("asset_job_get", get_for(pa, c)) == c
    assert snapshot(alpha) == added and snapshot(beta) == beta_original
    print("PASS: native Composite and Prop Set draft create/list/get over real stdio, distinct job/workflow IDs, "
          "restart/project isolation, old Prop reads preserved, corrupt index not overwritten; no source or generation.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    opt = cli.parse_args()
    with tempfile.TemporaryDirectory() as td:
        run(opt.binary.resolve(strict=True), Path(td))
