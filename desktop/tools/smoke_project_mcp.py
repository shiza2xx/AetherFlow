#!/usr/bin/env python3
"""Exercise the shipped native project MCP against a disposable, offline fixture."""
import argparse
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import uuid
import zlib


def png(path, rgb):
    def chunk(name, body):
        return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))
    w, h = 96, 64
    header = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    content = (b"\x00" + bytes(rgb) * w) * h
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                     + chunk(b"IDAT", zlib.compress(content)) + chunk(b"IEND", b""))


def run(binary, root, ffmpeg):
    root.mkdir(parents=True, exist_ok=True)
    (root / "aetherflow-project.json").write_text(json.dumps({
        "format": 1, "id": "project-fixture12345", "name": "Northern Workshop"
    }), encoding="utf-8")
    unity = root / "UnityTestFixture"
    (unity / "ProjectSettings").mkdir(parents=True)
    (unity / "Assets").mkdir()
    (unity / "ProjectSettings" / "ProjectVersion.txt").write_text("Offline evidence fixture, not a Unity run.\n")
    inbox = root / "unity-evidence-inbox"
    inbox.mkdir()
    png(inbox / "before.png", (54, 72, 90))
    png(inbox / "after.png", (90, 110, 125))
    png(inbox / "replacement.png", (110, 133, 154))
    for role, color in (("before", "0x36485a"), ("after", "0x5a6e7d")):
        subprocess.run([ffmpeg, "-y", "-v", "error", "-f", "lavfi", "-i", f"color=c={color}:s=96x64:r=12",
                        "-t", "1", "-threads", "1", "-c:v", "libx264", "-pix_fmt", "yuv420p",
                        str(inbox / f"{role}.mp4")], check=True)

    process = subprocess.Popen([str(binary), "--project-mcp", str(root)], stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8")
    sequence = 0

    def send(message):
        process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        process.stdin.flush()

    def rpc(method, params=None):
        nonlocal sequence
        sequence += 1
        send({"id": sequence, "method": method, "params": params or {}})
        line = process.stdout.readline()
        if not line:
            raise RuntimeError(f"MCP exited: {process.stderr.read()}")
        reply = json.loads(line)
        assert reply["id"] == sequence, reply
        return reply.get("result", reply.get("error"))

    def call(name, args=None, fail=False):
        result = rpc("tools/call", {"name": name, "arguments": args or {}})
        body = json.loads(result["content"][0]["text"])
        assert result["isError"] == fail, body
        assert body["ok"] != fail, body
        return body.get("data")

    try:
        rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo":
                           {"name": "aetherflow-local-smoke", "version": "1"}})
        send({"method": "notifications/initialized"})
        names = {t["name"] for t in rpc("tools/list")["tools"]}
        assert {"plan_create", "task_update_progress", "unity_report_publish", "unity_report_replace_evidence"} <= names
        assert "notebook_open" not in names
        assert "blender_export" in names
        before = sorted(str(p.relative_to(root)) for p in root.rglob("*"))
        call("blender_export", {
            "projectId": "project-fixture12345",
            "commandId": str(uuid.uuid4()),
            "expectedRevision": 21,
            "finalGlbSha256": "a" * 64,
            "deliveryIssueTarget": {
                "projectId": "project-fixture12345",
                "windowInstance": str(uuid.uuid4()),
                "characterId": "character-Test01",
                "cardGeneration": 2,
                "proof": str(uuid.uuid4()),
            },
            "format": "fbx",
        }, fail=True)
        assert before == sorted(str(p.relative_to(root)) for p in root.rglob("*"))
        plan = call("plan_create", {"name": "Combat Hall", "idempotencyKey": "native-smoke-plan"})
        task = call("task_create", {"name": "Review training hall", "parentId": plan["id"],
                                    "data": {"priority": "High"}})
        moved = call("task_update_progress", {"id": task["id"], "expectedRevision": task["revision"], "progress": 60})
        assert moved["data"]["progress"] == 60
        call("task_update_progress", {"id": task["id"], "expectedRevision": task["revision"], "progress": 80}, fail=True)
        request = {
            "name": "Hall lighting verification", "summary": "Synthetic before and after frames; Unity was not opened.",
            "category": "Scene", "unityProjectPath": str(unity), "taskIds": [task["id"]],
            "checks": ["Synchronized video pair was imported."],
            "evidence": {"before": "before.png", "after": "after.png", "beforeVideo": "before.mp4", "afterVideo": "after.mp4"},
            "idempotencyKey": "native-smoke-report",
        }
        receipt = call("unity_report_publish", request)
        assert len(receipt["artifacts"]) == 4 and not receipt["replayed"], receipt
        assert call("unity_report_publish", request)["replayed"]
        report = receipt["report"]
        replacement = {"id": report["id"], "expectedRevision": report["revision"], "role": "after",
                       "path": str(root / "aetherflow-project.json"), "reason": "Evidence update",
                       "idempotencyKey": "native-smoke-replace"}
        call("unity_report_replace_evidence", replacement, fail=True)
        replacement["path"] = "replacement.png"
        updated = call("unity_report_replace_evidence", replacement)["report"]
        assert updated["revision"] > report["revision"]
        assert call("unity_report_list")[0]["id"] == report["id"]
        totals = call("project_get_status")["counts"]
        assert totals["plan"] == totals["task"] == totals["unityReport"] == 1, totals
        print(f"PASS: {len(names)} scoped tools advertised; Planner and real MP4 evidence round trip verified.")
    finally:
        process.stdin.close()
        if process.wait(timeout=15):
            raise RuntimeError(process.stderr.read())


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("--ffmpeg", default="ffmpeg")
    cli.add_argument("--fixture", type=Path, help="Keep a fixture at this new directory for the GUI smoke.")
    args = cli.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.fixture:
        if args.fixture.exists():
            cli.error("--fixture must not exist")
        run(binary, args.fixture.resolve(), args.ffmpeg)
    else:
        with tempfile.TemporaryDirectory() as tmp:
            run(binary, Path(tmp) / "project", args.ffmpeg)
