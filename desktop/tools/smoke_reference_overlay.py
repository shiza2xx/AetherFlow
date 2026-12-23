"""QA: actual native Model Review artwork overlay, clean PNG capture and clear."""
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time
import zlib

exe = str(Path(sys.argv[1]).resolve(strict=True))
output = Path(sys.argv[2])
output.mkdir(parents=True, exist_ok=True)
workbench = len(sys.argv)>3 and sys.argv[3]=='--workbench'

def png(width,height,rgba):
    def chunk(kind,data):
        return struct.pack(">I",len(data))+kind+data+struct.pack(">I",zlib.crc32(kind+data)&0xffffffff)
    return b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",struct.pack(">2I5B",width,height,8,6,0,0,0))+chunk(b"IDAT",zlib.compress((b"\0"+bytes(rgba)*width)*height))+chunk(b"IEND",b"")

def glb():
    positions=struct.pack("<9f",-1.,-0.8,0.,1.,-0.8,0.,0.,1.,0.)
    faces=struct.pack("<3H",0,1,2)
    data=positions+faces
    data+=b"\0"*((-len(data))%4)
    doc=dict(asset={"version":"2.0"},scene=0,scenes=[{"nodes":[0]}],
        nodes=[{"name":"Triangle","mesh":0}],
        meshes=[{"primitives":[{"attributes":{"POSITION":0},"indices":1,"material":0}]}],
        materials=[{"doubleSided":True,"pbrMetallicRoughness":{"baseColorFactor":[0.65,0.75,0.3,1.0]}}],
        buffers=[{"byteLength":len(data)}],
        bufferViews=[{"buffer":0,"byteOffset":0,"byteLength":len(positions),"target":34962},
                     {"buffer":0,"byteOffset":len(positions),"byteLength":len(faces),"target":34963}],
        accessors=[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[-1,-0.8,0],"max":[1,1,0]},
                   {"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR","min":[0],"max":[2]}])
    meta=json.dumps(doc,separators=(",",":")).encode()
    meta+=b" "*((-len(meta))%4)
    chunks=struct.pack("<I4s",len(meta),b"JSON")+meta+struct.pack("<I4s",len(data),b"BIN\0")+data
    return struct.pack("<4sII",b"glTF",2,len(chunks)+12)+chunks

def until(fn, reason, seconds=35):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        result=fn()
        if result:
            return result
        time.sleep(.6)
    raise AssertionError(reason)

with tempfile.TemporaryDirectory(prefix="af-reference-overlay-") as tmp:
    root=Path(tmp)
    fixture=root/"fixture"; fixture.mkdir()
    (fixture/"fixture.glb").write_bytes(glb())
    # Square, distinctive saturated guide, with no dependency on a real user image.
    (fixture/"fixture.png").write_bytes(png(128,128,[246,35,203,255]))
    home=root/"home"; home.mkdir()
    env=dict(os.environ,HOME=str(home),LIBGL_ALWAYS_SOFTWARE="1",WINIT_UNIX_BACKEND="x11",
             AETHERFLOW_QA_REFERENCE_FIXTURE=str(fixture))
    env.pop("WAYLAND_DISPLAY",None)
    if workbench:
        env["AETHERFLOW_QA_REFERENCE_WORKBENCH"]="1"
    for k in ("DATA","CACHE","CONFIG","RUNTIME"):
        d=root/k; d.mkdir(mode=0o700)
        env[f"XDG_{k}_HOME" if k!="RUNTIME" else "XDG_RUNTIME_DIR"]=str(d)
    with (output/"runtime.log").open("wb") as log:
        app=subprocess.Popen([exe,"--reduce-motion"],env=env,stdout=log,stderr=log)
        try:
            until(lambda:(fixture/"root.txt").exists(),"QA project not created")
            project=Path((fixture/"root.txt").read_text())
            window=subprocess.check_output(["timeout","30s","xdotool","search","--sync","--onlyvisible","--pid",str(app.pid),
                                            "--name","AetherFlow Desktop"],text=True).splitlines()[0]
            subprocess.run(["xdotool","windowsize",window,"1320","960"],check=True)
            shot=root/"shot.png"
            crop="480x360+300+280"
            def snap(path=shot):
                subprocess.run(["import","-window",window,str(path)],check=True)
                return path
            def rgb(path):
                return subprocess.check_output(["convert",str(path),"-crop",crop,"+repage","-depth","8","rgb:-"])
            def tap(phrase, timeout=20):
                words=phrase.lower().split()
                end=time.monotonic()+timeout
                while time.monotonic()<end:
                    snap()
                    enlarged=root/"large.png"
                    subprocess.run(["convert",str(shot),"-resize","200%",str(enlarged)],check=True)
                    for psm in ("11","6"):
                        tab=subprocess.check_output(["tesseract",str(enlarged),"stdout","--psm",psm,"tsv"],
                                                    text=True,stderr=subprocess.DEVNULL)
                        lines={}
                        for line in tab.splitlines()[1:]:
                            row=line.split("\t")
                            if len(row)>=12 and row[0]=="5" and row[11]:
                                lines.setdefault(tuple(row[1:5]),[]).append(row)
                        for line in lines.values():
                            visible=[r[11].strip("[]()|").lower() for r in line]
                            for i in range(len(visible)-len(words)+1):
                                if visible[i:i+len(words)]!=words: continue
                                r=line[i]
                                x=(int(r[6])+int(r[8])//2)//2
                                y=(int(r[7])+int(r[9])//2)//2
                                if x<980: continue
                                print(f"Native control: {phrase} at {x},{y}",flush=True)
                                subprocess.run(["xdotool","mousemove","--window",window,str(x),str(y),"click","1"],check=True)
                                return
                    time.sleep(.6)
                snap(output/("missing-"+phrase.replace(" ","-")+".png"))
                raise AssertionError("No painted native control: "+phrase)
            def frames():
                return sorted(project.glob("characters/**/viewer-capture-*/frame.png"))
            def capture(count):
                for _ in range(3):
                    tap("Save viewport PNG")
                    try: return until(lambda:frames() if len(frames())>=count else None,"capture not ready",7)
                    except AssertionError: pass
                raise AssertionError("Native capture did not save a PNG")
            if workbench:
                tap("Inspect in 3D Workbench")
                time.sleep(4)
                base=rgb(snap(output/"workbench-overlay-off.png"))
                tap("Reference overlay")
                def on():
                    now=rgb(snap(output/"workbench-overlay-on.png"))
                    changed=sum(abs(a-b)>12 for a,b in zip(base,now))
                    return changed if changed>30000 else None
                changed=until(on,"Linked managed Workbench reference did not visibly overlay its model")
                time.sleep(1)
                tap("Clear")
                until(lambda:rgb(snap(output/"workbench-overlay-cleared.png"))==base,
                      "Cleared managed Workbench reference did not restore its model viewport")
                print(f"native_workbench_reference_overlay_visible_and_clear_verified changed_channels={changed}",flush=True)
                sys.exit(0)
            # Wait for the true capture path to prove the GLB is painted.
            first=capture(1)[0]
            base_bytes=first.read_bytes()
            time.sleep(1.5)
            base=rgb(snap(output/"overlay-off.png"))
            tap("Reference overlay")
            def overlay_visible():
                now=rgb(snap(output/"overlay-on.png"))
                count=sum(abs(a-b)>12 for a,b in zip(base,now))
                return count if count>30000 else None
            changed=until(overlay_visible,"Reference layer did not change the actual painted viewport")
            second=next(p for p in capture(2) if p!=first)
            assert second.read_bytes()==base_bytes, "Reference overlay contaminated the clean model PNG"
            print("Native overlay changed pixels and its saved PNG matched the bare PNG",flush=True)
            # The file may already be present while the asynchronous Save
            # status finishes repainting and moves the dock buttons. Wait for
            # the stable post-save layout before locating Clear.
            time.sleep(2.5)
            for _ in range(3):
                tap("Clear")
                try:
                    until(lambda:rgb(snap(output/"overlay-cleared.png"))==base,
                          "Clear did not restore exact model viewport on this click",5)
                    break
                except AssertionError:
                    now=rgb(snap(output/"overlay-cleared.png"))
                    print("Clear retry: changed channel count",sum(a!=b for a,b in zip(base,now)),flush=True)
            else:
                raise AssertionError("Clear did not restore exact model viewport")
            print(f"native_reference_overlay_visible_clear_clean_capture_verified changed_channels={changed}",flush=True)
        finally:
            app.terminate()
            app.wait(timeout=10)
