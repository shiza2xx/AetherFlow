#!/usr/bin/python3
"""Test-only metadata and note peer: no external connection or commands."""
import hashlib
import json
import os
import re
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
            saved = dict(thread)
            if fault in {"provisional-time", "provisional-archived", "split-durable-time", "foreign-durable-tree"}:
                saved["createdAt"] += 1
            if fault == "foreign-durable-tree":
                saved["sessionId"] = "sibling-private-tree"
            durable.write_text(json.dumps(saved))
        response(i, conversation(thread))
    elif method == "thread/list":
        assert params == {"archived": False, "currentAccountOnly": True, "cwd": cwd,
                          "includedThreadIds": [identity], "limit": 1, "useStateDbOnly": True}
        rows = [json.loads(durable.read_text())] if durable.exists() and fault not in {"archived","provisional-archived"} else []
        response(i, {"data": rows, "nextCursor": None})
    elif method == "thread/read":
        assert params == {"threadId": identity, "includeTurns": False}
        thread = json.loads(durable.read_text())
        if fault == "split-durable-time":
            thread["createdAt"] += 1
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
        if fault == "tamper-color-context-on-resume":
            path, = Path(cwd).glob("color-context-*/request.json")
            raw = path.read_bytes()
            path.write_bytes(bytes([raw[0] ^ 1]) + raw[1:])
        if fault == "tamper-depth-style-on-resume":
            path, = Path(cwd).glob("depth-context-*/artwork/02-depth-style-example.png")
            data = path.read_bytes()
            path.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
        if fault == "replace-depth-parent-on-resume":
            path = Path((profile / "fixture-depth-parent").read_text())
            replacement = path.with_suffix(".fixture-replacement")
            replacement.write_bytes(path.read_bytes())
            replacement.replace(path)
        if fault == "replace-texture-guide-on-resume":
            path = Path((profile / "fixture-texture-guide").read_text())
            replacement = path.with_suffix(".fixture-replacement")
            replacement.write_bytes(path.read_bytes())
            replacement.replace(path)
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
        message, *images = params["input"]
        assert message["type"] == "text" and message["text_elements"] == []
        turn = "fixture-note-" + str((profile / "fixture-methods.log").read_text().count("turn/start"))
        response(i, {"turn": {"id": turn}})
        def event(method, params):
            print(json.dumps({"jsonrpc":"2.0","method":method,"params":params}), flush=True)
        def final_event(t, text):
            event("item/completed", {"threadId": identity, "turnId": t,
                  "item": {"id": "native-final", "type": "agentMessage", "phase": "final_answer", "text": text}})
        def complete(t, status="completed"):
            event("turn/completed", {"threadId": identity, "turn": {"id":t, "status":status}})
        event("item/agentMessage/delta", {"threadId":"other-thread","turnId":turn,
            "itemId":"foreign","delta":"Foreign text must be ignored."})
        if message["text"] == "One explicit fixture note.":
            assert not images
            event("item/agentMessage/delta", {"threadId":identity,"turnId":turn,
                "itemId":"native-note","delta":"Fixture answer."})
            complete(turn)
            continue
        text = message["text"]
        folder = text.split(" at ",1)[1].split("/request.json",1)[0]
        if folder.startswith("color-context-"):
            root = Path(cwd) / folder
            raw = (root / "request.json").read_bytes()
            digest = hashlib.sha256(raw).hexdigest()
            data = json.loads(raw)
            target = data["target"]
            assert folder == "color-context-" + digest
            assert "Request SHA-256: " + digest in text
            assert data["stage"] == "views" and data["kind"] == "character-color-slot-v1"
            assert target["slotId"] == "reference-head-left" and target["purpose"] == "color"
            assert target["part"] == "head" and target["view"] == "left" and target["state"] == "empty"
            assert target["headHairMode"] == "simplified"
            assert "simplify only the hair geometry" in target["headHairGuidance"]
            assert target["savedPrompt"] == "Original saved head color prompt with a clear left profile."
            assert [r["slot_id"] if "slot_id" in r else r.get("slotId") for r in target["references"]] == [None,"reference-head-front"]
            assert target["references"][1]["role"] == "pending-canonical-color-anchor"
            assert len(data["skills"]) == 3 and "aetherflow-ai-depth-maps" not in data["skills"]
            assert images == [{"type":"localImage","path":str(root / r["file"])} for r in target["references"]]
            for r in target["references"]:
                assert hashlib.sha256((root / r["file"]).read_bytes()).hexdigest() == r["sha256"]
            attempt = text.split("AETHERFLOW_COLOR_ACK ", 1)[1].split(" ", 1)[0]
            closures = [data["skills"][key]["closureSha256"] for key in sorted(data["skills"])]
            checked_digest = "0" * 64 if fault == "wrong-color-context-ack" else digest
            marker = "AETHERFLOW_COLOR_ACK " + " ".join([attempt, checked_digest, *closures])
            final_event(turn, "Clean left-profile view of the head, matching the saved design and palette.\n" + marker)
            complete(turn)
            continue
        if folder.startswith("depth-context-"):
            root = Path(cwd) / folder
            raw_context = (root / "request.json").read_bytes()
            digest = hashlib.sha256(raw_context).hexdigest()
            data = json.loads(raw_context)
            target = data["target"]
            assert folder == "depth-context-" + digest
            assert "Request SHA-256: " + digest in text
            assert data["stage"] == "views" and data["kind"] == "character-depth-slot-v1"
            assert target["slotId"] == "depth-head-left" and target["purpose"] == "depth"
            assert target["part"] == "head" and target["view"] == "left" and target["state"] == "empty"
            assert target["savedPrompt"] == "Manual prompt for the exact left Depth slot."
            assert target["bundledStyleId"] == "aetherflow-ai-depth-maps/references/depth-style-example.png"
            first, style = target["references"]
            assert first["slotId"] == "reference-head-left" and first["role"] == "pending-current-color-view"
            assert style["slotId"] is None and style["role"] == "depth-style-example"
            assert style["sha256"] == "579b7d25ec8f05fa036417cfe32ddac928017673f0a8861fee7b7669ab302adb"
            assert images == [{"type":"localImage","path":str(root / r["file"])} for r in (first, style)]
            for r in (first, style):
                assert hashlib.sha256((root / r["file"]).read_bytes()).hexdigest() == r["sha256"]
            assert "pending, not approved" in text and "four-view example for smooth grayscale volume only" in text
            assert "Return text only" in text and "do not generate or submit images" in text
            attempt = text.split("AETHERFLOW_DEPTH_ACK ", 1)[1].split(" ", 1)[0]
            checked_digest = "0" * 64 if fault == "wrong-depth-ack-request" else digest
            final_event(turn, "One left-profile Depth prompt with smooth grayscale and a black background.\nAETHERFLOW_DEPTH_ACK " + attempt + " " + checked_digest)
            complete(turn)
            continue
        if folder.startswith("texture-context-"):
            root = Path(cwd) / folder
            raw_context = (root / "request.json").read_bytes()
            digest = hashlib.sha256(raw_context).hexdigest()
            data = json.loads(raw_context)
            target = data["target"]
            assert folder == "texture-context-" + digest and "Request SHA-256: " + digest in text
            assert data["stage"] == "texture-references" and data["kind"] == "character-texture-slot-v1"
            assert target["slotId"] == "texture-reference-1-back" and target["view"] == "back"
            assert target["groupId"] == "upper_body" and target["part"] == "body"
            assert target["savedPrompt"] == "Manual prompt for upper body from the back."
            assert "texture-reference-1-back (upper_body, back)" in text and "Return text only" in text
            refs = target["references"]
            assert len(refs) == 7 and refs[0]["slotId"] is None
            assert [r["slotId"] for r in refs[1:3]] == ["texture-guide-upper_body-front", "texture-guide-upper_body-back"]
            assert [r["role"] for r in refs[1:]] == ["mesh-projection-guide"] * 2 + ["accepted-color-reference"] * 4
            assert {r["slotId"] for r in refs[3:]} == {"reference-body-" + side for side in ("back","front","left","right")}
            assert images == [{"type":"localImage","path":str(root / r["file"])} for r in refs]
            for r in refs:
                assert hashlib.sha256((root / r["file"]).read_bytes()).hexdigest() == r["sha256"]
            attempt = text.split("AETHERFLOW_TEXTURE_ACK ", 1)[1].split(" ", 1)[0]
            checked_digest = "0" * 64 if fault == "wrong-texture-ack-request" else digest
            final_event(turn, "One back projection prompt for the exact upper body group.\nAETHERFLOW_TEXTURE_ACK " + attempt + " " + checked_digest)
            complete(turn)
            continue
        attempt = re.search(r"AETHERFLOW_SOURCE_ACK ([0-9a-f-]{36}) ",text).group(1)
        assert folder.startswith("source-context-") and len(folder) == len("source-context-") + 64
        root = Path(cwd) / folder
        raw = (root / "request.json").read_bytes()
        digest = hashlib.sha256(raw).hexdigest()
        assert folder == "source-context-" + digest
        assert "Request SHA-256: " + digest in text
        manifest = json.loads(raw)
        assert manifest["stage"] == "source"
        is_plan = manifest["purpose"] == "reference-plan-draft"
        if is_plan:
            assert "\n\nDraft a Character reference plan for the exact attached Source artwork and brief." in text
            assert manifest["referencePlan"] is None
            assert images == [{"type":"localImage","path":str(root / row["file"])} for row in manifest["artwork"]]
        else:
            assert not images
            assert manifest["purpose"] == "source-note"
            assert re.search(r"\n\nOne Source context note(?: [AB])?\.$", text)
        for record in manifest["artwork"]:
            assert hashlib.sha256((root / record["file"]).read_bytes()).hexdigest() == record["sha256"]
        for skill, record in manifest["skills"].items():
            assert (root / record["entry"]).is_file()
            for path, digest in record["files"].items():
                assert hashlib.sha256((root / "skills" / skill / path).read_bytes()).hexdigest() == digest
        pipeline = manifest["skills"]["aetherflow-character-pipeline"]["closureSha256"]
        planning = manifest["skills"]["aetherflow-reference-planning"]["closureSha256"]
        body = "Fixture answer."
        if is_plan:
            body = """# Character reference plan
## User goals
- Keep the working character design aligned with the supplied reference.
## Visible evidence
- The original has a single indigo swatch; do not treat unseen features as evidence.
## Assumptions for hidden parts
- Assumption: rear garments continue the same simple fabric pattern.
## Identity and proportions
- Maintain the existing character silhouette and avoid inventing a costume piece.
## Painterly style
- Use clean color blocks with subtle shaped shadow rather than rendered gloss.
## Hair at rest
- Verify the original outline before deciding the separation of the hair locks.
## Clothing, attachments and asymmetry from the character's own left and right
- Inspect exactly the customer's image before assigning any side-specific details.
## Shared front, side and back assumptions
- Infer obscured panel backs consistently without changing the visible colors.
## Validation landmarks
- Verify the same width and placement of visible panels at matching camera crop."""
            if fault == "invalid-reference-plan":
                body = "# Character reference plan\n\nIncomplete and not eligible for review."
            elif fault == "second-valid-reference-plan":
                body += "\n- Compare the second returned note to the unmodified source."
        acknowledgment = body + "\nAETHERFLOW_SOURCE_ACK " + " ".join(
            [attempt, folder.removeprefix("source-context-"), pipeline, planning])
        previous_file = profile / "fixture-previous-source-response.json"
        if fault in {"prior-source-turn","wrong-current-attempt"}:
            previous = json.loads(previous_file.read_text())
            assert previous["turn"] != turn and previous["attempt"] != attempt and previous["folder"] == folder
            if fault == "prior-source-turn":
                final_event(previous["turn"],previous["text"])
                complete(previous["turn"])
                final_event(turn,"Fixture B response without acknowledgment.")
            else:
                final_event(turn,previous["text"])
            complete(turn)
        else:
            final_event(turn,acknowledgment)
            if fault=="duplicate-current-final":
                final_event(turn,acknowledgment)
            if fault=="failed-source-turn":
                complete(turn,"failed")
            elif fault=="interrupted-source-turn":
                complete(turn,"interrupted")
            else:
                complete(turn)
                if fault!="duplicate-current-final":
                    previous_file.write_text(json.dumps({"turn":turn,"attempt":attempt,"folder":folder,"text":acknowledgment}))
    else:
        raise RuntimeError("unsupported test method")
