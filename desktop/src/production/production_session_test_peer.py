#!/usr/bin/python3
"""Test-only metadata and note peer: no external connection or commands."""
import hashlib
import json
import os
from pathlib import Path
import sys


def deny(event, _args):
    if event.startswith("socket.") or event in {"os.system", "subprocess.Popen", "os.exec"}:
        raise PermissionError("no network or commands in test peer")


sys.addaudithook(deny)
profile = Path(os.environ["CODEX_HOME"])
cwd = os.getcwd()
durable = profile / "fixture-durable.json"
fault_path = profile / "fixture-fault"
fault = fault_path.read_text().strip() if fault_path.exists() else ""
identity = "018f1234-0123-7abc-8def-000000000025"
resumed = False


def conversation(thread):
    return {"thread": thread, "cwd": cwd, "approvalPolicy": "never",
            "modelProvider": "openai", "sandbox": {"type": "readOnly", "networkAccess": False}}


def response(i, result):
    print(json.dumps({"id": i, "result": result}), flush=True)


for raw in sys.stdin:
    req = json.loads(raw)
    method, params = req["method"], req.get("params", {})
    with (profile / "fixture-methods.log").open("a") as log:
        log.write(f"{os.getpid()} {method}\n")
    if method == "initialized":
        assert "id" not in req
        continue
    i = req["id"]
    if method == "initialize":
        response(i, {"userAgent": "strict-fixture/0.172.0-alpha.2", "codexHome": str(profile)})
    elif method == "account/read":
        assert params == {"refreshToken": False}
        user = "test-other-owner" if fault == "other-account" else "test-private-owner"
        changed = fault == "other-workspace" or (resumed and fault == "workspace-on-resume")
        routing = {"chatgptAccountId": "other-space" if changed else "test-space",
                   "backendOrigin": "https://chatgpt.com/backend-api/",
                   "accountRoutingOverride": "NO_CONSTRAINT"}
        response(i, {"account": {"type": "chatgpt", "email": "never-save@example.invalid"},
                     "userId": None if fault == "missing-account-id" else user,
                     "workspaceRouting": None if fault == "missing-workspace" else routing})
    elif method == "thread/start":
        assert params == {"cwd": cwd, "ephemeral": False, "sandbox": "read-only", "approvalPolicy": "never"}
        assert not durable.exists()
        thread = {"id": identity, "sessionId": "private-tree-id", "cwd": cwd,
                  "createdAt": 1760000000, "ephemeral": False, "turns": [], "source": "appServer",
                  "status": {"type": "idle"}, "cliVersion": "0.172.0-alpha.2", "modelProvider": "openai"}
        if fault != "vanishes":
            durable.write_text(json.dumps(thread))
        response(i, conversation(thread))
    elif method == "thread/list":
        assert params == {"archived": False, "currentAccountOnly": True, "cwd": cwd,
                          "includedThreadIds": [identity], "limit": 1, "useStateDbOnly": True}
        rows = [json.loads(durable.read_text())] if durable.exists() and fault != "archived" else []
        response(i, {"data": rows, "nextCursor": None})
    elif method == "thread/read":
        assert params == {"threadId": identity, "includeTurns": False}
        thread = json.loads(durable.read_text())
        if fault == "active":
            thread["status"] = {"type": "active", "activeFlags": []}
        elif fault in {"not-loaded", "cold-resume"}:
            thread["status"] = {"type": "notLoaded"}
        elif fault == "alias":
            thread["cwd"] = cwd + "/."
        response(i, {"thread": thread})
    elif method == "thread/resume":
        assert params == {"threadId": identity, "cwd": cwd, "excludeTurns": True,
                          "sandbox": "read-only", "approvalPolicy": "never"}
        thread = json.loads(durable.read_text())
        if fault == "foreign-on-resume":
            thread["cwd"] += "/different"
        elif fault == "sibling-on-resume":
            thread["id"] = "018f1234-0123-7abc-8def-000000000026"
        elif fault == "not-loaded":
            thread["status"] = {"type": "notLoaded"}
        elif fault == "wrong-provider":
            print(json.dumps({"id": i, "error": {"code": -32600, "message": "provider mismatch",
                                                  "data": {"type": "modelProviderMismatch"}}}), flush=True)
            continue
        resumed = True
        if fault == "tamper-source-context-on-resume":
            path, = Path(cwd).glob("source-context-*/skills/aetherflow-reference-planning/SKILL.md")
            raw = path.read_bytes()
            path.write_bytes(bytes([raw[0] ^ 1]) + raw[1:])
        result = conversation(thread)
        if fault == "wide-sandbox":
            result["sandbox"] = {"type": "workspaceWrite", "networkAccess": True}
        response(i, result)
    elif method == "turn/start":
        assert params["threadId"] == identity
        assert params["cwd"] == cwd and params["approvalPolicy"] == "never"
        assert params["sandboxPolicy"] == {"type": "readOnly", "networkAccess": False}
        message, = params["input"]
        assert message["type"] == "text" and message["text_elements"] == []
        if message["text"] != "One explicit fixture note.":
            text = message["text"]
            assert text.endswith("\n\nOne Source context note.")
            folder = text.split(" at ",1)[1].split("/request.json",1)[0]
            assert folder.startswith("source-context-") and len(folder) == len("source-context-") + 64
            root = Path(cwd) / folder
            raw = (root / "request.json").read_bytes()
            digest = hashlib.sha256(raw).hexdigest()
            assert folder == "source-context-" + digest
            assert "Request SHA-256: " + digest in text
            manifest = json.loads(raw)
            assert manifest["stage"] == "source"
            for record in manifest["artwork"]:
                assert hashlib.sha256((root / record["file"]).read_bytes()).hexdigest() == record["sha256"]
            for skill, record in manifest["skills"].items():
                assert (root / record["entry"]).is_file()
                for path, digest in record["files"].items():
                    assert hashlib.sha256((root / "skills" / skill / path).read_bytes()).hexdigest() == digest
        turn = "fixture-note-turn"
        response(i, {"turn": {"id": turn}})
        def event(method, params):
            print(json.dumps({"jsonrpc":"2.0","method":method,"params":params}), flush=True)
        event("item/agentMessage/delta", {"threadId":"other-thread","turnId":turn,
            "itemId":"foreign","delta":"Foreign text must be ignored."})
        event("item/agentMessage/delta", {"threadId":identity,"turnId":turn,
            "itemId":"native-note","delta":"Fixture answer."})
        event("turn/completed", {"threadId":identity,"turn":{"id":turn,"status":"completed"}})
    else:
        raise RuntimeError("unsupported test method")
