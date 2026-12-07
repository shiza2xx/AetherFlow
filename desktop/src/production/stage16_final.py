"""Generate and independently validate an exact final character candidate."""
import json
import sys
from pathlib import Path

import bpy

sys.path.insert(0, str(Path(__file__).resolve().parent))
import export_candidate
import validate_workflow
from stage13_verify import active_materials, inspect_skin, read_blend, sha


def run(cfg):
    source, output = (Path(cfg[k]).resolve() for k in ("input", "output"))
    if source == output or sha(source) != cfg["inputHash"]:
        raise ValueError("Final export requires the exact approved weight master and a separate output.")
    mode = cfg["mode"]
    if mode == "verify-editable":
        if sha(output) != cfg["inputHash"]:
            raise ValueError("Editable master must be a byte-identical copy.")
        objects = read_blend(output)
        skin = inspect_skin(objects)
        active_materials([obj for obj in objects if obj.type == "MESH"])
        if any(im.users and im.source not in ("FILE", "GENERATED", "VIEWER")
               or im.users and im.source == "FILE" and not im.packed_file for im in bpy.data.images):
            raise ValueError("Editable master still depends on external or unsupported image assets.")
        if bpy.data.libraries or any(block.users and not block.packed_file for block in bpy.data.sounds) \
                or any(block.users and not block.packed_file for block in bpy.data.fonts if block.filepath != "<builtin>") \
                or bpy.data.cache_files or bpy.data.movieclips or bpy.data.volumes:
            raise ValueError("Editable master has dependencies outside the packed BLEND.")
        if sha(output) != cfg["inputHash"]:
            raise ValueError("Editable copy changed while reopening it.")
        return {"outputHash": cfg["inputHash"], "profile": "editable-source",
                "reopened": True, "triangles": skin["triangles"], "bones": skin["bones"]}
    root = Path.cwd().resolve()
    evidence = root / "export-evidence.json"
    if mode == "generate-final":
        if output.exists():
            raise ValueError("Final candidate path already exists.")
        payload = {"source": str(source), "output": str(output), "format": "glb",
                   "inputHash": cfg["inputHash"], "report": str(evidence)}
        target = export_candidate.main
    elif mode == "verify-final":
        out_hash = cfg["outputHash"]
        if sha(output) != out_hash:
            raise ValueError("Generated GLB bytes changed before independent verification.")
        payload = {"root": str(root), "source": str(source), "candidate": str(output),
                   "evidence": str(evidence), "inputHash": cfg["inputHash"],
                   "inputHashes": [cfg["inputHash"]], "outputHash": out_hash,
                   "candidateModelHash": out_hash, "checkKey": "final-export-valid",
                   "mode": "final-export", "outputReport": str(root / "independent-final.json")}
        target = validate_workflow.main
    else:
        raise ValueError("Unknown final proof operation.")
    temp = root / (mode + "-details.json")
    with temp.open("x", encoding="utf-8") as handle:
        json.dump(payload, handle)
    sys.argv = [sys.argv[0], "--", str(temp)]
    target()
    if sha(source) != cfg["inputHash"]:
        raise ValueError("Approved master changed during final export.")
    if mode == "verify-final":
        if sha(output) != cfg["outputHash"]:
            raise ValueError("Final bytes changed during the independent verification.")
        audit = json.loads((root / "independent-final.json").read_text(encoding="utf-8"))
        if audit["details"].get("deliveryDecision") == "rejected-material-loss":
            why = audit["details"]["materialLimitations"][0]
            raise ValueError("GLB would lose a material channel: " + json.dumps(why, ensure_ascii=False))
        return {"outputHash": cfg["outputHash"], "audit": audit}
    manifest = json.loads(evidence.read_text(encoding="utf-8"))
    return {"outputHash": sha(output), "manifest": manifest}


if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[-1]).read_text(encoding="utf-8"))
    report = Path(cfg["report"])
    try:
        details = run(cfg)
        result = {"format": 1, "mode": cfg["mode"], "autoexec": "disabled",
                  "blenderVersion": bpy.app.version_string, "sourceHash": cfg["inputHash"], **details}
    except Exception as error:
        with report.open("x", encoding="utf-8") as handle:
            json.dump({"error": str(error)}, handle)
        raise
    with report.open("x", encoding="utf-8") as handle:
        json.dump(result, handle, allow_nan=False)
