"""Exercise the real native Character Workbench confirmation on an isolated QA fixture."""
import hashlib
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
import tomllib
import uuid

exe = str(Path(sys.argv[1]).resolve(strict=True))
seed = str(Path(sys.argv[2]).resolve(strict=True))

def until(fn, label, seconds=45):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        result = fn()
        if result:
            return result
        time.sleep(.4)
    raise AssertionError(label)

with tempfile.TemporaryDirectory(prefix="af-character-window-") as tmp:
    out = Path(tmp)
    cfg = out / "local-config"
    home = out / "home"
    home.mkdir()
    env = dict(os.environ, HOME=str(home), LIBGL_ALWAYS_SOFTWARE="1",
               WINIT_UNIX_BACKEND="x11", AETHERFLOW_QA_CHAR_INSPECT_SEED=seed,
               AETHERFLOW_QA_CHAR_INSPECT_CONFIG=str(cfg))
    env.pop("WAYLAND_DISPLAY", None)
    for key in ("DATA", "CACHE", "CONFIG", "RUNTIME"):
        d = out / key
        d.mkdir(mode=0o700)
        env[f"XDG_{key}_HOME" if key != "RUNTIME" else "XDG_RUNTIME_DIR"] = str(d)
    with (out/"window.log").open("wb") as window_log:
        gui = subprocess.Popen([exe, "--reduce-motion"], env=env, stdout=window_log, stderr=window_log)
        mcp = None
        try:
            until(lambda: cfg.exists() and cfg.stat().st_size > 0, "no isolated native navigation config")
            cap = tomllib.loads(cfg.read_text())["mcp_servers"]["aetherflow_project"]
            cfg.unlink()
            child_env = {k: v for k, v in env.items() if not k.startswith("AETHERFLOW_QA_CHAR_INSPECT_")}
            mcp = subprocess.Popen([cap["command"], *cap["args"]], env={**child_env, **cap["env"]},
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=window_log,
                                   text=True)
            counter = 0
            def rpc(method, params=None, notify=False):
                global counter
                counter += 1
                packet = dict(jsonrpc="2.0", method=method)
                if params is not None:
                    packet["params"] = params
                if not notify:
                    packet["id"] = counter
                mcp.stdin.write(json.dumps(packet) + "\n")
                mcp.stdin.flush()
                if notify:
                    return None
                assert select.select([mcp.stdout], [], [], 30)[0], f"native RPC timed out: {method}"
                reply = json.loads(mcp.stdout.readline())
                assert reply["id"] == counter
                return reply["result"]

            rpc("initialize", {"protocolVersion":"2025-06-18", "clientInfo":{"name":"qa", "version":"1"}, "capabilities":{}})
            rpc("notifications/initialized", notify=True)
            root = Path(cap["args"][1])
            project = json.loads((root/"aetherflow-project.json").read_text())["id"]
            def call(name, **args):
                result = rpc("tools/call", {"name":name,"arguments":{"projectId":project,**args}})
                return json.loads(result["content"][0]["text"])
            def context():
                res = call("ui_get_context")
                return res.get("data", {})
            def snapshot():
                return {str(p.relative_to(root)):hashlib.sha256(p.read_bytes()).digest()
                        for p in (root/"characters").rglob("*") if p.is_file()}
            shot = out/"shot.png"
            window = subprocess.check_output(["timeout","25s","xdotool","search","--sync","--onlyvisible",
                                              "--pid",str(gui.pid),"--name","AetherFlow Desktop"],text=True).splitlines()[0]
            subprocess.run(["xdotool","windowsize",window,"1320","960"],check=True)
            def tap_words(phrase, timeout=16):
                limit=time.monotonic()+timeout
                step=0
                last_words = []
                tokens = phrase.lower().split()
                while time.monotonic()<limit:
                    enlarged=out/"enlarged.png"
                    subprocess.run(["import","-window",window,str(shot)],check=True)
                    subprocess.run(["convert",str(shot),"-resize","200%",str(enlarged)],check=True)
                    for psm in ("11","6"):
                        data=subprocess.check_output(["tesseract",str(enlarged),"stdout","--psm",psm,"tsv"],
                                                     text=True,stderr=subprocess.DEVNULL)
                        rows = [r.split("\t") for r in data.splitlines()[1:]]
                        buckets = {}
                        for r in rows:
                            if len(r)>=12 and r[0]=="5" and r[11]:
                                buckets.setdefault(tuple(r[1:5]), []).append(r)
                        last_words += [" ".join(r[11] for r in line) for line in buckets.values()]
                        for line in buckets.values():
                            words=[r[11].strip("[]()|").lower() for r in line]
                            for i in range(len(words)-len(tokens)+1):
                                if words[i:i+len(tokens)]==tokens:
                                    r=line[i]
                                    xy=[str((int(r[6])+int(r[8])//2)//2),str((int(r[7])+int(r[9])//2)//2)]
                                    subprocess.run(["xdotool","mousemove","--window",window,*xy,"click","1"],check=True)
                                    return
                    movement=("4","4","4","5","5","5","5","4")[step%8]
                    subprocess.run(["xdotool","mousemove","--window",window,"880","720","click",
                                    "--repeat","2",movement],check=True)
                    step+=1
                    time.sleep(.4)
                # Only synthetic fixture UI text; the temporary capability is never displayed or printed.
                capture=os.environ.get("AETHERFLOW_QA_CHARACTER_SCREENSHOTS")
                if capture:
                    import shutil
                    Path(capture).mkdir(parents=True,exist_ok=True)
                    shutil.copyfile(shot,Path(capture)/"missing-confirm-control.png")
                print("Relevant fixture labels:",sorted({s for s in last_words
                      if any(k in s.lower() for k in ("workbench","character","decline","inspect","texture"))})[:40],
                      flush=True)
                raise AssertionError(f"no painted button: {phrase}")
            target = until(lambda: context().get("editorOpenTarget"), "Texture repair did not expose its live target")
            before = snapshot()
            subprocess.run(["xdotool","mousemove","--window",window,"970","700","click","--repeat","10","5"],check=True)
            def args(t, **over):
                return dict({"commandId":str(uuid.uuid4()),"editorOpenTarget":t,
                             "characterId":t["characterId"],"artifactId":t["sourceSha256"]},**over)
            target=until(lambda: context().get("editorOpenTarget"),"no fresh target after scroll")
            wrong = call("model_workbench_character_open", **args(target, characterId="character-Decoy1"))
            assert not wrong.get("ok"), "cross-Character offer unexpectedly accepted"
            offered = call("model_workbench_character_open", **args(target)).get("data", {})
            assert offered.get("status") == "awaiting-user-confirmation", "the native offer did not paint"
            assert offered.get("blenderStarted") is False and offered.get("workbenchOpened") is False
            assert snapshot() == before, "the native offer altered the Character"
            tap_words("Confirm inspection")
            until(lambda: context().get("mode") == "model-workbench","native confirm did not open Workbench",28)
            def tap_return_from_heading():
                subprocess.run(["import","-window",window,str(shot)],check=True)
                width=int(subprocess.check_output(["identify","-format","%w",str(shot)],text=True))
                crop=out/"workbench-return-control.png"
                # Filled buttons are ignored by sparse full-screen OCR. Crop the
                # first of the three right-aligned controls in the Workbench heading.
                left=width-402
                subprocess.run(["convert",str(shot),"-crop",f"200x38+{left}+69","+repage",
                                "-resize","350%","-colorspace","Gray",str(crop)],check=True)
                label=subprocess.check_output(["tesseract",str(crop),"stdout","--psm","7"],
                                              text=True,stderr=subprocess.DEVNULL).strip().lower()
                if label!="back to texture repair":
                    return False
                subprocess.run(["xdotool","mousemove","--window",window,str(left+100),"87","click","1"],
                               check=True)
                return True
            until(tap_return_from_heading,"exact painted return to Texture repair did not match",12)
            again=until(lambda: context().get("editorOpenTarget"),"did not return to exact Texture repair")
            assert all(target[k] == again[k] for k in ("characterId","sourceSha256","revision"))
            assert snapshot() == before, "inspection changed Character source or route"
            print("Native Character Workbench offer, explicit inspection, return, and unchanged Character bytes verified")
        finally:
            if mcp is not None:
                mcp.terminate()
                mcp.wait(timeout=10)
            gui.terminate()
            gui.wait(timeout=10)
