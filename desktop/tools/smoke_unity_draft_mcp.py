#!/usr/bin/env python3
"""Exercise Unity drafts via the native MCP, using only offline synthetic media."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

from smoke_project_mcp import png


class Client:
    def __init__(self, binary, root):
        self.p = subprocess.Popen([str(binary), "--project-mcp", str(root)],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, encoding="utf-8")
        self.sequence = 0

    def send(self, message):
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        self.p.stdin.flush()

    def rpc(self, method, params=None):
        self.sequence += 1
        self.send({"id": self.sequence, "method": method, "params": params or {}})
        line = self.p.stdout.readline()
        if not line:
            raise RuntimeError(f"MCP exited: {self.p.stderr.read()}")
        response = json.loads(line)
        assert response["id"] == self.sequence, response
        return response["result"]

    def call(self, name, args=None, fail=None):
        result = self.rpc("tools/call", {"name": name, "arguments": args or {}})
        envelope = json.loads(result["content"][0]["text"])
        assert result["isError"] == bool(fail), envelope
        assert envelope["ok"] != bool(fail), envelope
        if fail:
            assert fail.lower() in json.dumps(envelope).lower(), envelope
        return envelope.get("data")

    def __enter__(self):
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo":
                               {"name": "aetherflow-draft-local-smoke", "version": "1"}})
        self.send({"method": "notifications/initialized"})
        names = {t["name"] for t in self.rpc("tools/list")["tools"]}
        assert {"unity_report_create", "unity_report_attach"} <= names
        return self

    def __exit__(self, *exc):
        self.p.stdin.close()
        if self.p.wait(timeout=15):
            raise RuntimeError(self.p.stderr.read())


def sha(file):
    return hashlib.sha256(file.read_bytes()).hexdigest()


def snapshot(root):
    return {f.relative_to(root).as_posix(): sha(f) for f in root.rglob("*")
            if f.is_file() and not f.is_symlink() and not f.name.endswith(".lock")}


def fixture(root, marker, name, ffmpeg):
    root.mkdir(parents=True)
    (root / "aetherflow-project.json").write_text(json.dumps({
        "format": 1, "id": marker, "name": name
    }), encoding="utf-8")
    inbox = root / "unity-evidence-inbox"
    inbox.mkdir()
    for role, rgb, color in (("before", (54, 72, 90), "0x36485a"),
                             ("after", (90, 110, 125), "0x5a6e7d")):
        png(inbox / f"{role}.png", rgb)
        subprocess.run([ffmpeg, "-v", "error", "-f", "lavfi", "-i", f"color=c={color}:s=192x128:r=12",
                        "-t", "1", "-threads", "1", "-c:v", "libx264", "-pix_fmt", "yuv420p",
                        str(inbox / f"{role}.mp4")], check=True)
    return inbox


def run(binary, parent, ffmpeg):
    a_id, b_id = "project-UnityDraft01", "project-UnityDraft02"
    alpha, beta = parent / "alpha", parent / "beta"
    inbox = fixture(alpha, a_id, "Draft Workshop", ffmpeg)
    b_inbox = fixture(beta, b_id, "Independent Workshop", ffmpeg)
    recipes = dict(before="before.png", after="after.png", beforeVideo="before.mp4", afterVideo="after.mp4")
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        task = a.call("task_create", {"name": "Inspect courtyard lighting"})
        other = b.call("task_create", {"name": "Unrelated task"})
        assert task["id"] != other["id"]
        request = dict(name="Courtyard light check", summary="Synthetic cloud fixture; Unity was not run.",
                       category="Scene", checks=["Camera comparison fixture"], taskIds=[task["id"]],
                       idempotencyKey="courtyard-draft-test")
        old_a, old_b = snapshot(alpha), snapshot(beta)
        a.call("unity_report_create", request | {"projectId": b_id}, fail="project does not match")
        a.call("unity_report_create", request | {"taskIds": [other["id"]]}, fail="task not found")
        assert snapshot(alpha) == old_a and snapshot(beta) == old_b
        opened = a.call("unity_report_create", request | {"projectId": a_id})
        r = opened["report"]
        assert r["draft"] and r["revision"] == 1 and not r["evidence"] and r["taskIds"] == [task["id"]]
        assert a.call("unity_report_create", request)["replayed"]
        a.call("unity_report_create", request | {"name": "Conflict"}, fail="different content")
        attach = dict(id=r["id"], projectId=a_id, expectedRevision=1, evidence=recipes)
        (inbox / "broken.png").write_bytes(b"not an image")
        (inbox / "spoof.mp4").write_text("ffconcat version 1.0\nfile 'before.mp4'\n", encoding="utf-8")
        if os.name == "posix":
            os.symlink(b_inbox / "before.png", inbox / "link.png")
            os.link(b_inbox / "after.png", inbox / "hardlink.png")
        old_a, old_b = snapshot(alpha), snapshot(beta)
        b.call("unity_report_attach", attach, fail="project does not match")
        b.call("unity_report_attach", attach | {"projectId": b_id}, fail="not found")
        a.call("unity_report_attach", attach | {"expectedRevision": 2}, fail="revision changed")
        a.call("unity_report_attach", attach | {"evidence": {"before": str(b_inbox/"before.png")}}, fail="plain file name")
        a.call("unity_report_attach", attach | {"evidence": {"before": "../beta/unity-evidence-inbox/before.png"}}, fail="plain file name")
        a.call("unity_report_attach", attach | {"evidence": {"before": "before.png", "after": "broken.png"}}, fail="PNG")
        a.call("unity_report_attach", attach | {"evidence": {"beforeVideo": "spoof.mp4"}}, fail="ffprobe")
        if os.name == "posix":
            a.call("unity_report_attach", attach | {"evidence": {"before": "link.png"}}, fail="unavailable or unsafe")
            a.call("unity_report_attach", attach | {"evidence": {"after": "hardlink.png"}}, fail="hard link")
        assert snapshot(alpha) == old_a and snapshot(beta) == old_b
        receipt = a.call("unity_report_attach", attach)
        saved = receipt["report"]
        assert saved["draft"] and saved["revision"] == 2 and len(receipt["artifacts"]) == 4
        assert saved["taskIds"] == [task["id"]]
        for role, file in recipes.items():
            media = saved["evidence"][role]
            stored = alpha / "unity-report-media" / (media["sha256"] + "." + media["extension"])
            assert media["sha256"] == sha(inbox / file) == sha(stored)
        old_a = snapshot(alpha)
        a.call("unity_report_attach", attach, fail="revision changed")
        a.call("unity_report_attach", attach | {"expectedRevision": 2}, fail="already set")
        assert snapshot(alpha) == old_a and snapshot(beta) == old_b
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        assert a.call("unity_report_list") == [saved]
        assert a.call("task_list")[0]["id"] == task["id"]
        assert b.call("unity_report_list") == []
    # Synthetic evidence only: check the app-side report -> Planner handoff.
    # This never claims a Unity Editor render or an approved gameplay result.
    unity = alpha / "unity-editor-fixture"
    unity.mkdir()
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        successor = a.call("task_create", {"name": "Verify gameplay after courtyard lighting",
                                           "data": {"dependencies": [task["id"]]}})
        query = {"kind": "task", "id": successor["id"]}
        assert [x["id"] for x in a.call("plan_get_context", query)["blockers"]] == [task["id"]]
        published = a.call("unity_report_publish", {
            "name": "Published courtyard evidence fixture",
            "summary": "Synthetic fixture. No Unity Editor run.",
            "unityProjectPath": str(unity), "projectId": a_id, "category": "Scene",
            "checks": ["Preserve before/after attachment bytes"], "taskIds": [task["id"]],
            "evidence": recipes, "idempotencyKey": "courtyard-publish-qa",
        })["report"]
        assert not published["draft"] and published["taskIds"] == [task["id"]]
        for role, name in recipes.items():
            assert published["evidence"][role]["sha256"] == sha(inbox / name)
        assert a.call("plan_get_context", {"kind": "task", "id": published["taskIds"][0]})["found"]
        assert not b.call("plan_get_context", {"kind": "task", "id": published["taskIds"][0]})["found"]
        # Attaching a report is not equivalent to approving the task.
        blocked = a.call("plan_get_context", query)
        assert [x["id"] for x in blocked["blockers"]] == [task["id"]]
        assert blocked["target"]["revision"] == successor["revision"]
        a.call("task_update", {"id": task["id"], "expectedRevision": successor["revision"],
                               "status": "Done"})
        assert a.call("plan_get_context", query)["blockers"] == []
        assert not b.call("plan_get_context", query)["found"]
        assert b.call("unity_report_list") == []
    with Client(binary, alpha) as a:
        assert a.call("plan_get_context", query)["blockers"] == []
        by_id = {r["id"]: r for r in a.call("unity_report_list")}
        assert by_id[saved["id"]] == saved and by_id[published["id"]] == published
    print("PASS: exact report evidence, explicit Planner approval and next task reopen. Synthetic only, no Unity Editor.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("--ffmpeg", default="ffmpeg")
    cli.add_argument("--fixture", type=Path)
    args = cli.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.fixture:
        run(binary, args.fixture.resolve(), args.ffmpeg)
    else:
        with tempfile.TemporaryDirectory() as tmp:
            run(binary, Path(tmp), args.ffmpeg)
