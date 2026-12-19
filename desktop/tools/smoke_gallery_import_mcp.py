#!/usr/bin/env python3
"""Verify local Gallery MCP intake, byte preservation and project separation."""
import argparse
import json
import os
from pathlib import Path
import tempfile

from smoke_project_mcp import png
from smoke_unity_draft_mcp import Client, snapshot


def emit(p, value):
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(value), encoding="utf-8")


def configure(root, project, name, concept_id):
    emit(root / "aetherflow-project.json", dict(format=1, id=project, name=name))
    emit(root / "gallery.json", dict(version=1, gallery=dict(concepts=[
        dict(id=concept_id, name=name, description="Manual concept", archived=False,
             images=[], revision=1, character_id=None),
        dict(id="concept-ArchiveTest1", name="Archived study", description="", archived=True,
             images=[], revision=2, character_id=None),
    ])))
    emit(root / "review.json", dict(format=1, review=dict(current=None, candidate=None, previous=None)))
    inbox = root / "gallery-inbox"
    inbox.mkdir()
    return inbox


def run(binary, parent):
    alpha, beta = parent / "alpha", parent / "beta"
    p1, p2 = "project-GalleryTest1", "project-GalleryTest2"
    g1, g2 = "concept-GalleryTest1", "concept-GalleryTest2"
    inbox = configure(alpha, p1, "Gate Silhouette", g1)
    other = configure(beta, p2, "Quiet Study", g2)
    png(inbox / "front.png", (18, 87, 130))
    png(inbox / "side.png", (184, 142, 71))
    png(other / "external.png", (42, 42, 42))
    (inbox / "bad.png").write_bytes(b"not an image")
    (inbox / "copy.png").write_bytes((inbox / "front.png").read_bytes())
    if os.name == "posix":
        os.symlink(other / "external.png", inbox / "link.png")
        os.link(other / "external.png", inbox / "hardlink.png")
    old_a, old_b = snapshot(alpha), snapshot(beta)
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        tool = next(t for t in a.rpc("tools/list")["tools"] if t["name"] == "gallery_import")
        assert not tool["annotations"]["readOnlyHint"]
        request = dict(projectId=p1, conceptId=g1, expectedRevision=1,
                       files=["front.png", "side.png", "copy.png"])
        b.call("gallery_import", request, fail="project does not match")
        a.call("gallery_import", request | {"conceptId": g2}, fail="not found")
        a.call("gallery_import", request | {"conceptId": "concept-ArchiveTest1", "expectedRevision": 2},
               fail="archived")
        a.call("gallery_import", request | {"expectedRevision": 2}, fail="revision changed")
        a.call("gallery_import", request | {"files": ["front.png", "bad.png"]}, fail="unrecognized image")
        a.call("gallery_import", request | {"files": ["../beta/gallery-inbox/external.png"]}, fail="plain file name")
        a.call("gallery_import", request | {"files": [str(other / "external.png")]}, fail="plain file name")
        a.call("gallery_import", request | {"files": ["HTTPS://example.invalid/icon.png"]}, fail="plain file name")
        if os.name == "posix":
            a.call("gallery_import", request | {"files": ["link.png"]}, fail="unsafe")
            a.call("gallery_import", request | {"files": ["hardlink.png"]}, fail="hard link")
        assert snapshot(alpha) == old_a and snapshot(beta) == old_b
        result = a.call("gallery_import", request)
        assert result["added"] == 2 and result["duplicates"] == 1, result
        concept = result["concept"]
        assert concept["character_id"] is None and concept["revision"] == 2
        assert [x["name"] for x in concept["images"]] == ["front.png", "side.png"]
        for image in concept["images"]:
            stored = alpha / "gallery-media" / (image["sha256"] + "." + image["extension"])
            assert stored.read_bytes() == (inbox / image["name"]).read_bytes()
            assert stored.with_name(image["sha256"] + ".preview.png").is_file()
        new_a = snapshot(alpha)
        a.call("gallery_import", request, fail="revision changed")
        again = a.call("gallery_import", request | {"expectedRevision": 2})
        assert again == dict(concept=concept, added=0, duplicates=3), again
        assert snapshot(alpha) == new_a and snapshot(beta) == old_b
        for suffix in ("characters.json", "assets.json"):
            assert not (alpha / suffix).exists() and not (beta / suffix).exists()
        assert new_a["review.json"] == old_a["review.json"]
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        assert a.call("reference_list", {"query": "gate silhouette"}) == [concept]
        assert b.call("reference_list", {"query": "quiet study"})[0]["images"] == []
        front, side = [image["sha256"] for image in concept["images"]]
        draft = a.call("asset_job_create", dict(
            projectId=p1, mode="prop-set", imageGenerationMode="manual",
            name="Outer gate", target="Reconstruct both sides of the gate",
        ))["job"]
        state = lambda job: dict(projectId=p1, id=job["id"], expectedRevision=job["revision"])
        select = lambda sha, **extra: dict(conceptId=g1, conceptRevision=2, imageSha256=sha, **extra)
        def update(job, **changes):
            return a.call("asset_job_update", state(job) | changes)["job"]
        attach = update(draft, sourceGallery=select(front))
        crop = dict(x=1, y=2, width=16, height=20)
        cropped = update(attach, expectedSourceSha256=front, sourceCrop=crop)
        assert cropped["sourceCrop"] == crop
        checkpoint = snapshot(alpha)
        a.call("asset_job_update", state(cropped) | dict(sourceGallery=select(side)),
               fail="No source was replaced")
        a.call("asset_job_update", state(cropped) | dict(sourceGallery=select(side, replaceSourceSha256=side)),
               fail="exact current sourceArtifactId")
        a.call("asset_job_update", state(attach) | dict(sourceGallery=select(side, replaceSourceSha256=front)),
               fail="draft changed")
        assert snapshot(alpha) == checkpoint
        same = update(cropped, sourceGallery=select(front, replaceSourceSha256=front))
        assert same == cropped
        replaced = update(cropped, sourceGallery=select(side, replaceSourceSha256=front))
        assert replaced["sourceArtifactId"] == side
        assert replaced["sourceCrop"] is None and replaced["stage"] == "source"
        assert replaced["workflowId"] == cropped["workflowId"] and replaced["catalogStatus"] == "idle"
        for sha, name in [(front, "front.png"), (side, "side.png")]:
            assert (alpha / "asset-studio-sources" / draft["id"] / sha / "original.png").read_bytes() == (
                inbox / name
            ).read_bytes()
        assert a.call("asset_job_get", dict(projectId=p1, id=draft["id"]))["job"] == replaced
        assert b.call("reference_list", {"query": "quiet study"})[0]["images"] == []
    print("PASS: explicit Gallery source change preserved the draft and originals, guarded stale edits, and reset only the replaced crop.")
    print("PASS: staged gallery import added exactly two originals and previews, rejected invalid/foreign sources, and reopened without duplicates.")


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
