#!/usr/bin/env python3
"""Real native stdio using a local synthetic, already-partitioned route fixture.

This tests prompt lineage and persistence, not Blender projection/FBX creation.
"""
import argparse
import json
from pathlib import Path
import tempfile

from smoke_color_view_mcp import CHAR, DECOY, REVISION, fixture
from smoke_manual_color_prompts_mcp import CONTEXT, SAVE, request
from smoke_project_mcp import png
from smoke_rig_handoff_mcp import emit, inventory, sha
from smoke_unity_draft_mcp import Client

TEXTURE = "texture-reference"
TEXT = "Сохрани кромки и пропорции на передней проекции группы. Матовая фактура, без изменения геометрии."


def content_snapshot(root):
    return {key: value for key, value in inventory(root).items()
            if Path(key).name not in {".characters.lock", ".production.lock"}}


def member(route, name, data, triangles=None):
    ext = Path(name).suffix[1:]
    digest = sha(data)
    path = route.parent / "production-files" / f"{digest}.{ext}"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return dict(sha256=digest, original=name, extension=ext, bytes=len(data), triangles=triangles)


def path_of(route, artifact):
    return route.parent / "production-files" / f'{artifact["sha256"]}.{artifact["extension"]}'


def setup(root, project):
    args, route, image, _ = fixture(root, project, (43, 95, 51))
    st = json.loads(route.read_bytes())
    def pixels(key, rgb):
        path = image.with_name(key + ".png")
        png(path, rgb)
        return member(route, path.name, path.read_bytes())

    for part_i, part in enumerate(("head", "body")):
        for face_i, face in enumerate(("front", "back", "left", "right")):
            for purpose in ("reference", "depth"):
                key = f"{purpose}-{part}-{face}"
                st["items"][key] = [pixels(key, (13 + 29 * part_i, 25 + face_i, 61 if purpose == "reference" else 17))]
        for prefix in ("mesh", "segmented"):
            key = f"{prefix}-{part}"
            st["items"][key] = [member(route, key + ".glb", key.encode(), 1)]
    groups = []
    for index, (key, part) in enumerate((("head", "head"), ("upper_body", "body"), ("lower_body", "body"))):
        groups.append(dict(
            id=key, name=key, source=part, components=1, swatch=[63, 19, 190],
            model=member(route, key + ".fbx", ("model " + key).encode()),
            front=pixels(key + "-front", (15 + index, 92, 81)),
            back=pixels(key + "-back", (15 + index, 92, 93)),
        ))
    baseline = member(route, "group.baseline.blend", b"local test baseline")
    group_manifest = member(route, "groups.json", b'{"run":1}')
    st["groups"] = dict(
        inventory=[dict(sources=[st["items"][f"segmented-{part}"][0]["sha256"]
                                 for part in ("head", "body")], count=3, model=baseline,
                        report=member(route, "inventory.json", b'{"count":3}'))],
        runs=[dict(inventory=0, baseline=baseline, manifest=group_manifest, groups=groups,
                   overview=[groups[0]["front"]] * 4)],
        inventory_current=0, run_current=0,
    )
    st["completed"] = 8
    emit(route, st)
    return dict(projectId=project, id=CHAR, expectedRevision=REVISION,
                expectedSourceSha256s=args["expectedSourceSha256s"]), route, st


def rows(client, scope, group):
    out = request(client, CONTEXT, scope | {"purpose": TEXTURE, "groupId": group})
    assert not out["generationDispatched"]
    assert out["groupId"] == group and out["stage"] == "texture-references"
    return out, {row["view"]: row for row in out["targets"]}


def run(binary, base):
    a, b = base / "A", base / "B"
    scope, route, state = setup(a, "project-TextureTestA")
    other, remote, _ = setup(b, "project-TextureTestB")
    start_a, start_b = content_snapshot(a), content_snapshot(b)
    head = state["groups"]["runs"][0]["groups"][0]
    with Client(binary, a) as client, Client(binary, b) as foreign:
        assert client.call("guided_workflow_get", {"id": CHAR})["manualTexturePromptContext"]["groupIds"] == [
            "head", "upper_body", "lower_body"]
        assert "manualTexturePromptContext" not in client.call("guided_workflow_get", {"id": DECOY})
        request(client, CONTEXT, scope | {"purpose": TEXTURE}, "exact current texture group")
        request(client, CONTEXT, scope | {"purpose": TEXTURE, "groupId": "unknown"}, "exact current texture group")
        request(client, CONTEXT, scope | {"purpose": TEXTURE, "groupId": "head", "id": DECOY},
                "active Prepare texture references")
        request(client, CONTEXT, scope, "active Color and depth")
        request(client, CONTEXT, scope | {"purpose": TEXTURE, "groupId": "head", "expectedRevision": REVISION - 1},
                "revision changed")
        request(foreign, CONTEXT, scope | {"purpose": TEXTURE, "groupId": "head"}, "does not match this session")
        out, slots = rows(client, scope, "head")
        _, other_slots = rows(foreign, other, "head")
        _, body_slots = rows(client, scope, "upper_body")
        front, back = slots["front"], slots["back"]
        assert front["slotId"] == "texture-reference-0-front" and front["state"] == "ready"
        assert front["lineageHash"] not in (back["lineageHash"], other_slots["front"]["lineageHash"],
                                           body_slots["front"]["lineageHash"])
        assert out["groupGeometrySha256"] == head["model"]["sha256"]
        refs = front["references"]
        assert len(refs) == 8 and refs == back["references"]
        assert [r["sha256"] for r in refs if r["role"] == "original-source-art"] == scope["expectedSourceSha256s"]
        assert [(r["slotId"], r["sha256"]) for r in refs if r["role"] == "mesh-projection-guide"] == [
            ("texture-guide-head-front", head["front"]["sha256"]),
            ("texture-guide-head-back", head["back"]["sha256"]),
        ]
        accepted = [r for r in refs if r["role"] == "accepted-color-reference"]
        assert [r["slotId"] for r in accepted] == [
            "reference-head-front", "reference-head-back", "reference-head-left", "reference-head-right",
        ]
        assert all(r["sha256"] == state["items"][r["slotId"]][0]["sha256"] for r in accepted)
        assert all(x["mime"] == "image/png" and "localPath" not in x and "localName" not in x for x in refs)
        assert content_snapshot(a) == start_a and content_snapshot(b) == start_b
        output = dict(slotId=front["slotId"], lineageHash=front["lineageHash"], prompt=TEXT)
        save = scope | {"groupId": "head", "outputs": [output]}
        for group, status in (("upper_body", "stale-or-owner-mismatch"), ("head", "stale-lineage")):
            candidate = (output if group != "head" else output | {"lineageHash": back["lineageHash"]})
            result = request(client, SAVE, save | {"groupId": group, "outputs": [candidate]})
            assert result["saved"] == 0 and result["results"][0]["status"] == status
        request(client, SAVE, scope | {"outputs": [output]}, "active Color and depth")
        assert content_snapshot(a) == start_a

        for artifact, phrase in [(head["front"], "projection guide"), (head["model"], "group geometry"),
                                 (state["groups"]["runs"][0]["manifest"], "partition manifest"),
                                 (state["items"]["reference-head-left"][0], "checksum changed")]:
            path = path_of(route, artifact)
            original = path.read_bytes()
            path.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
            tampered = content_snapshot(a)
            request(client, CONTEXT, scope | {"purpose": TEXTURE, "groupId": "head"}, phrase)
            request(client, SAVE, save, phrase)
            assert content_snapshot(a) == tampered
            path.write_bytes(original)
        path = path_of(route, head["back"])
        parked = path.with_suffix(".parked")
        path.rename(parked)
        request(client, CONTEXT, scope | {"purpose": TEXTURE, "groupId": "head"}, "back mesh projection guide")
        path.symlink_to(parked)
        request(client, CONTEXT, scope | {"purpose": TEXTURE, "groupId": "head"}, "back mesh projection guide")
        path.unlink()
        parked.rename(path)
        result = request(client, SAVE, save)
        assert result["saved"] == 1 and result["workflowRevision"] == REVISION + 1
        assert not result["generationDispatched"] and not result["stageAdvanced"]
        scope["expectedRevision"] += 1
        assert content_snapshot(b) == start_b

    with Client(binary, a) as reopened:
        _, slots = rows(reopened, scope, "head")
        assert slots["front"]["savedPrompt"] == TEXT and slots["back"]["savedPrompt"] is None
        before = route.read_bytes()
        replay = request(reopened, SAVE, save | {"expectedRevision": scope["expectedRevision"],
                                               "outputs": [output | {"prompt": TEXT + " Новый текст."}]})
        assert replay["results"][0]["status"] == "already-saved" and route.read_bytes() == before
        latest = json.loads(before)
        assert latest["completed"] == 8 and latest["items"] == state["items"]
        # A new verified partition can place another group into an existing slot index.
        run_state = latest["groups"]["runs"][0]
        run_state["groups"][0], run_state["groups"][1] = run_state["groups"][1], run_state["groups"][0]
        run_state["manifest"] = member(route, "groups.json", b'{"run":2}')
        latest["revision"] += 1
        scope["expectedRevision"] += 1
        emit(route, latest)
        _, head_again = rows(reopened, scope, "head")
        _, swapped = rows(reopened, scope, "upper_body")
        assert head_again["front"]["slotId"] == "texture-reference-1-front"
        assert swapped["front"]["slotId"] == output["slotId"]
        assert not head_again["front"]["savedPrompt"] and not swapped["front"]["savedPrompt"]
        assert swapped["front"]["lineageHash"] != output["lineageHash"]
        assert request(reopened, SAVE, save | {"groupId": "upper_body", "expectedRevision": latest["revision"]})[
            "results"][0]["status"] == "stale-lineage"
        assert json.loads(route.read_bytes()) == latest
    print("Real stdio: exact group/face, guides and accepted colors; wrong owner/hash refusals; persisted text, replay, and regrouping; no provider or stage advance.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="manual-texture-prompt-qa-") as temp:
        run(args.binary, Path(temp))
