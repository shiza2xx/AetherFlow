#!/usr/bin/python3
"""Test-only metadata and note peer: no external connection or commands."""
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
        response(i, {"account": {"type": "chatgpt", "email": "never-save@example.invalid"},
                     "userId": None if fault == "missing-account-id" else user})
    elif method == "thread/start":
        assert params == {"cwd": cwd, "ephemeral": False, "sandbox": "read-only", "approvalPolicy": "never"}
        assert not durable.exists()
        thread = {"id": identity, "sessionId": "private-tree-id", "cwd": cwd,
                  "createdAt": 1760000000, "ephemeral": False, "turns": [], "source": "appServer",
                  "status": {"type": "idle"}, "cliVersion": "0.172.0-alpha.2", "modelProvider": "openai"}
        if fault != "vanishes":
            durable.write_text(json.dumps(thread))
        response(i, {"thread": thread, "cwd": cwd})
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
        elif fault == "not-loaded":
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
        response(i, {"thread": thread})
    elif method == "turn/start":
        assert params["threadId"] == identity
        assert params["cwd"] == cwd and params["approvalPolicy"] == "never"
        assert params["sandboxPolicy"] == {"type": "readOnly", "networkAccess": False}
        assert params["input"] == [{"type":"text","text":"One explicit fixture note.","text_elements":[]}]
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
