"""Recreate the registered rest-pose GLB, only if it is byte-for-byte exact."""
import json
import sys
from pathlib import Path

import bpy
sys.path.insert(0, str(Path(__file__).resolve().parent))
from stage15_weights import model, export_rest_preview, sha


def run(cfg):
    source, preview=(Path(cfg[k]).resolve() for k in ("source","preview"))
    if cfg["mode"]!="rest-preview-retry" or preview==source or preview.exists() or sha(source)!=cfg["inputHash"]:
        raise ValueError("Expected the exact restored rig and a new scratch preview.")
    objects, _, skin, _ = model(source)
    if skin["triangles"]!=cfg["triangles"] or skin["bones"]!=cfg["bones"]:
        raise ValueError("The reopened rig no longer matches its recorded mesh and bones.")
    export_rest_preview(objects, preview)
    if sha(source)!=cfg["inputHash"] or preview.stat().st_size!=cfg["expectedBytes"] or sha(preview)!=cfg["expectedSha"]:
        raise ValueError("This Blender run could not recreate the exact saved GLB; no new preview may be registered.")
    return {"format":1,"mode":cfg["mode"],"autoexec":"disabled","blenderVersion":bpy.app.version_string,
            "sourceHash":cfg["inputHash"],"previewHash":cfg["expectedSha"],"previewBytes":cfg["expectedBytes"],
            "previewIsRestPose":True,"deformationQualityVerified":False}


if __name__=="__main__":
    cfg=json.loads(Path(sys.argv[sys.argv.index("--")+1]).read_bytes())
    with Path(cfg["report"]).open("x",encoding="utf-8") as out:
        try:
            result=run(cfg)
        except Exception as exc:
            json.dump({"error":str(exc)},out)
            raise
        json.dump(result,out,allow_nan=False)
