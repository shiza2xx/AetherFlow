#!/usr/bin/env python3
"""Check exact, non-selecting Planner route preparation on the real MCP stdio."""
import argparse
import json
from pathlib import Path
import tempfile

from smoke_gallery_import_mcp import emit
from smoke_project_mcp import png
from smoke_task_concept_mcp import configure_gallery, TARGET, DECOY
from smoke_task_production_mcp import fixture
from smoke_task_source_mcp import remove_from_concept
from smoke_unity_draft_mcp import Client, snapshot
from smoke_viewer_inspect_mcp import review


def run(binary, parent, models):
    alpha, beta = parent / "alpha", parent / "beta"
    decoy, wanted = "character-Decoy1", "character-Alpha1"
    cards = [(decoy, "Aster"), (wanted, "Aster")]
    pa = fixture(alpha, "A", "Northern Workshop", cards)
    pb = fixture(beta, "B", "Southern Workshop", cards)
    target = alpha / "characters" / wanted
    if models is not None:
        assert models[0].read_bytes() != models[1].read_bytes()
        review(target, dict(zip(("current", "candidate"), models)))
    inbox = configure_gallery(alpha, [(DECOY, "Another study", False), (TARGET, "The study", False)])
    configure_gallery(beta, [(TARGET, "Independent study", False)])
    index = alpha / "characters.json"
    baseline_catalog = json.loads(index.read_bytes())

    def stash(client, cid, version):
        return client.call("gallery_import", dict(projectId=pa, conceptId=cid,
                           expectedRevision=version, files=["view.png"]))["concept"]

    def reject(client, args, reason):
        result = client.rpc("tools/call", {"name": "task_prepare_character", "arguments": args})
        packet = json.loads(result["content"][0]["text"])
        assert result["isError"] and not packet["ok"], packet
        assert reason.lower() in json.dumps(packet).lower(), packet
        assert str(parent) not in json.dumps(packet), packet

    with Client(binary, alpha) as a, Client(binary, beta) as b:
        tools = {t["name"]: t for t in a.rpc("tools/list")["tools"]}
        assert not tools["task_prepare_character"]["annotations"]["readOnlyHint"]
        assert not tools["plan_start"]["annotations"]["readOnlyHint"]
        png(inbox / "view.png", (164, 65, 21))
        other = stash(a, TARGET, 1)["images"][0]
        png(inbox / "view.png", (22, 76, 151))
        concept = stash(a, TARGET, 2)
        source = concept["images"][1]
        assert [i["name"] for i in concept["images"]] == ["view.png", "view.png"]
        assert source["sha256"] != other["sha256"] and stash(a, DECOY, 1)["images"][0] == source
        gate = a.call("task_create", {"name": "Approve reference"})
        task = a.call("task_create", {"name": "Fit outfit", "data": {"progress": 37}})
        task = a.call("task_link_character", dict(projectId=pa, id=task["id"],
                      expectedRevision=task["revision"], characterId=wanted))
        task = a.call("task_update", dict(id=task["id"], expectedRevision=task["revision"],
                      data={"dependencies": [gate["id"]]}))
        task = a.call("task_link_concept", dict(projectId=pa, id=task["id"],
                      expectedRevision=task["revision"], conceptId=TARGET))
        args = dict(projectId=pa, id=task["id"], characterId=wanted, conceptId=TARGET,
                    expectedRevision=task["revision"], conceptRevision=concept["revision"],
                    imageSha256=source["sha256"])
        reject(a, args, "links changed")
        task = a.call("task_pin_source", {k: v for k, v in args.items() if k != "characterId"})
        args["expectedRevision"] = task["revision"]
        foreign = b.call("task_create", {"name": "Fit outfit"})
        a0, b0 = snapshot(alpha), snapshot(beta)
        reject(a, args, "Complete the dependency first: Approve reference")
        reject(b, args, "project does not match")
        reject(b, args | dict(projectId=pb, expectedRevision=foreign["revision"]),
               "Task not found in this project")
        assert snapshot(alpha) == a0 and snapshot(beta) == b0
        ready = a.call("task_update", dict(id=gate["id"], expectedRevision=task["revision"], status="Done"))
        reject(a, args, "Plan changed")
        args["expectedRevision"] = ready["revision"]
        a0 = snapshot(alpha)
        reject(a, args | dict(characterId=decoy), "links changed")
        reject(a, args | dict(conceptId=DECOY), "links changed")
        reject(a, args | dict(conceptRevision=1), "concept changed")
        reject(a, args | dict(imageSha256=other["sha256"]), "links changed")
        reject(a, args | dict(imageSha256="view.png"), "exact pinned source sha-256")
        reject(a, args | dict(path="outside"), "Unknown argument")
        assert snapshot(alpha) == a0
        gallery = alpha / "gallery.json"
        gallery_before = gallery.read_bytes()
        original = alpha / "gallery-media" / (source["sha256"] + ".png")
        preview = alpha / "gallery-media" / (source["sha256"] + ".preview.png")
        remove_from_concept(alpha, TARGET, source["sha256"])
        assert original.is_file() and preview.is_file()
        detached = snapshot(alpha)
        reject(a, args | dict(conceptRevision=concept["revision"] + 1), "not attached")
        assert snapshot(alpha) == detached
        gallery.write_bytes(gallery_before)
        for file in (original, preview):
            initial = file.read_bytes()
            file.write_bytes(initial[:-1] + bytes([initial[-1] ^ 1]))
            spoiled = snapshot(alpha)
            reject(a, args, "SHA-256")
            assert snapshot(alpha) == spoiled
            file.write_bytes(initial)
        if hasattr(Path, "symlink_to"):
            manifest = target / "review.json"
            original_review = manifest.read_bytes()
            manifest.unlink()
            try:
                manifest.symlink_to(beta / "characters" / wanted / "review.json")
            except OSError:
                pass  # Some Windows local test users may not create symlinks.
            else:
                reject(a, args, "Unsafe storage path: <project>")
                manifest.unlink()
            manifest.write_bytes(original_review)
        assert snapshot(alpha) == a0
        first = a.call("task_prepare_character", args)
        assert first == dict(projectId=pa, taskId=task["id"], characterId=wanted, conceptId=TARGET,
                             imageSha256=source["sha256"], referenceAdded=True,
                             boardRevision=ready["revision"], routeRevision=0, completed=0,
                             stage={"key": "source", "label": "Source artwork"}), first
        card_folder = target / "references"
        copied = card_folder / original.name
        assert copied.read_bytes() == original.read_bytes()
        cat = json.loads(index.read_bytes())
        assert cat["catalog"]["active"] == decoy
        linked = next(row for row in cat["catalog"]["entries"] if row["id"] == wanted)
        assert [r["id"] for r in linked["references"]] == [source["sha256"]]
        linked["references"] = []
        # The catalog serializer writes out new optional fields in some versions.
        assert cat == baseline_catalog, cat
        adopted = snapshot(alpha)
        changed = {key for key, value in adopted.items() if a0.get(key) != value}
        assert "characters.json" in changed and len(changed) == 3, changed
        assert all(key.startswith(f"characters/{wanted}/references/") for key in
                   changed - {"characters.json"}) and a0.keys() <= adopted.keys()
        expect = first | {"referenceAdded": False}
        assert a.call("task_prepare_character", args) == expect
        assert snapshot(alpha) == adopted and snapshot(beta) == b0

    # Synthetic saved phase from the GUI's Source approval; the process above
    # never wrote it. The GPUI regression separately exercises real approval.
    route_file = target / "production.json"
    emit(route_file, dict(format=1, revision=1, completed=1, items={}, floors={},
                          source=[source["sha256"]]))
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        frozen = snapshot(alpha)
        saved = a.call("task_prepare_character", args)
        assert saved == expect | dict(routeRevision=1, completed=1,
                                      stage={"key": "views", "label": "Color and depth views"})
        assert snapshot(alpha) == frozen and snapshot(beta) == b0
        read = a.call("guided_workflow_get", {"id": wanted})
        assert read["completed"] == saved["completed"] and read["revision"] == saved["routeRevision"]
        if models is not None:
            assert read["reviewSlots"]["candidate"] is not None
        pinned = a.call("task_pin_source", {k: v for k, v in (args | {
            "imageSha256": other["sha256"]}).items() if k != "characterId"})
        frozen = snapshot(alpha)
        reject(a, args | dict(expectedRevision=pinned["revision"], imageSha256=other["sha256"]),
               "already uses a different source")
        assert snapshot(alpha) == frozen and snapshot(beta) == b0
    print("PASS: stdio prepares one exact reference without selecting a card; stale/foreign/dependency/"
          "detached/tampered/frozen requests are rejected; saved route, Review and both projects survive restart.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("--review", type=Path, nargs=2, metavar=("CURRENT_GLB", "CANDIDATE_GLB"))
    args = cli.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        run(args.binary.resolve(strict=True), Path(tmp), args.review)
