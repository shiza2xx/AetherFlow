"""Qualify one exact stock CLI with disposable empty home; no login, thread or turn."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

EXPECTED = {
    "win32": "ca2ad541683b3743e62bc3fb8b4d226bb4b88b555314e902a9851b45dd5fcaf7",
    "linux": "b8c20a7af7f4608bd02dea61981fa42de10e49101ae19bfa9bff1ed6bc400ec0",
}
VERSION = "0.173.0" if sys.platform == "win32" else "0.172.0-alpha.2"

def verify(binary):
    with binary.open("rb") as f:
        assert hashlib.file_digest(f, "sha256").hexdigest() == EXPECTED[sys.platform], "Wrong stock native CLI."

    with tempfile.TemporaryDirectory(prefix="af empty signed-out probe ") as scratch:
        root = Path(scratch).resolve(strict=True)
        work, profile = root / "work", root / "profile"
        work.mkdir(mode=0o700)
        profile.mkdir(mode=0o700)
        env = {k: str(profile) for k in ("HOME", "USERPROFILE", "CODEX_HOME")}
        env.update({k: "http://127.0.0.1:9" for k in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY")})
        env["NO_PROXY"] = ""
        reqs = [
            {"id": 1, "method": "initialize", "params": {
                "clientInfo": {"name": "aetherflow", "title": "AetherFlow", "version": "0.1.0"}}},
            {"method": "initialized"},
            {"id": 2, "method": "account/read", "params": {"refreshToken": False}},
        ]
        args = [str(binary), "-c", "mcp_servers={}", "-c", "analytics.enabled=false",
                "app-server", "--listen", "stdio://"]
        # Keep the stream open until both responses are read, even if the server drops requests on EOF.
        child = subprocess.Popen(args, cwd=work, env=env, stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                 text=True, encoding="utf-8")
        import threading
        import queue
        events = queue.Queue()
        def pump():
            try:
                for line in child.stdout:
                    events.put(json.loads(line))
            finally:
                events.put(None)
        threading.Thread(target=pump, daemon=True).start()
        try:
            def send(req):
                child.stdin.write(json.dumps(dict(jsonrpc="2.0", **req)) + "\n")
                child.stdin.flush()
            def response(ident):
                for _ in range(40):
                    item = events.get(timeout=10)
                    assert item is not None, "Stock CLI closed the stream."
                    if item.get("id") == ident:
                        assert isinstance(item.get("result"), dict), "Stock CLI rejected the metadata request."
                        return item["result"]
                raise RuntimeError("No exact response.")
            send(reqs[0])
            info = response(1)
            assert info["userAgent"].split()[0].split("/", 1)[1] == VERSION
            assert Path(info["codexHome"]).resolve(strict=True).samefile(profile), "Wrong private home."
            exact = info["codexHome"] == str(profile)
            send(reqs[1])
            send(reqs[2])
            account = response(2)
            assert "account" in account and account["account"] is None, "Profile unexpectedly signed in."
            print(f"{sys.platform}: exact binary + version; private home matches; exact spelling={exact}; signed out.")
        finally:
            child.stdin.close()
            try:
                child.wait(timeout=4)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=4)

if __name__ == "__main__":
    verify(Path(sys.argv[1]).resolve(strict=True))
