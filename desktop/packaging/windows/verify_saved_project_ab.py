"""Offline Windows A→B fixture, invoked between real installs; no calls to Codex."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

PROJECT = "project-upgrade00001"
NAME = "AetherFlow update witness"
NOTE = "Проверка переноса. This Character was saved by installed build A."
CREATE = {
    "projectId": PROJECT, "name": NAME, "description": NOTE,
    "idempotencyKey": "native-windows-cross-build-project-fixture"
}


def ask(binary, project, name, arguments):
    messages = [
        {"id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "native-update-witness", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/call", "params": {"name": name, "arguments": arguments}},
    ]
    lines = "".join(json.dumps(dict(jsonrpc="2.0", **m)) + "\n" for m in messages)
    r = subprocess.run([str(binary.resolve(strict=True)), "--project-mcp", str(project.resolve(strict=True))],
                       input=lines, capture_output=True, text=True, encoding="utf-8", timeout=35, check=True)
    answer = [row for line in r.stdout.splitlines() if (row := json.loads(line)).get("id") == 2]
    assert len(answer) == 1 and "result" in answer[0], r.stdout
    result = answer[0]["result"]
    payload = json.loads(result["content"][0]["text"])
    assert payload["ok"] and not result["isError"], payload
    return payload["data"]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(mode, binary, project, witness):
    marker = project / "aetherflow-project.json"
    catalog = project / "characters.json"
    if mode == "create":
        project.mkdir()
        marker.write_text(json.dumps({"format": 1, "id": PROJECT, "name": NAME}), encoding="utf-8")
        created = ask(binary, project, "guided_character_create", CREATE)
        assert created["created"] and created["character"]["description"] == NOTE
        key = created["character"]["id"]
        route = ask(binary, project, "guided_workflow_get", dict(id=key))
        assert route["revision"] == 0 and route["completed"] == 0 and route["next"]["needsReference"]
        witness.write_text(json.dumps(dict(id=key, catalog=digest(catalog), marker=digest(marker),
                                           binary=digest(binary))), encoding="utf-8")
    else:
        pin = json.loads(witness.read_text(encoding="utf-8"))
        assert digest(binary) != pin["binary"], "The old and new installed executables are identical."
        assert digest(catalog) == pin["catalog"] and digest(marker) == pin["marker"]
        route = ask(binary, project, "guided_workflow_get", dict(id=pin["id"]))
        assert route["revision"] == 0 and route["completed"] == 0 and route["next"]["needsReference"]
        raw = json.loads(catalog.read_text(encoding="utf-8"))
        entry, = [x for x in raw["catalog"]["entries"] if x["id"] == pin["id"]]
        assert entry["name"] == NAME and entry["description"] == NOTE
        assert digest(catalog) == pin["catalog"] and digest(marker) == pin["marker"]
        print("Different installed executable reopened the exact Character saved under baseline A.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["create", "reopen"])
    parser.add_argument("binary", type=Path)
    parser.add_argument("project", type=Path)
    parser.add_argument("witness", type=Path)
    args = parser.parse_args()
    run(args.mode, args.binary, args.project, args.witness)
