#!/usr/bin/env python3
"""Exercise internal Rust submit with a deliberately synthetic Blender subprocess.

Provide the saved initial phase-13 index and its character artifacts; this does
not validate an actual .blend or register any MCP command.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from smoke_character_workbench_context_mcp import fixture
from smoke_rig_handoff_mcp import CHAR, sha


def engine(config):
    request = json.loads(config.read_bytes())
    assert request["mode"] == "workbench-scoped-audit"
    root = Path(os.environ["AF_MANAGED_WORKBENCH_FIXTURE"])
    work = config.parent
    source, output, preview = map(lambda k: Path(request[k]), ("input", "output", "preview"))
    operation = root / "characters" / CHAR / "workbench-corrections" / request["operationId"]
    assert source.parent == output.parent.parent == preview.parent.parent == work
    assert work != operation and source != output
    assert sha(source.read_bytes()) == request["inputHash"]
    contents = output.read_bytes()
    assert sha(contents) == request["outputHash"]
    assert request["targetObjects"] == ["Atelier_hair", "Atelier_head"]
    log = root / "fixture-engine.log"
    with log.open("a") as stream:
        stream.write(request["outputHash"] + "\n")
    report = Path(request["report"])
    for suffix in ("linked", "shared"):
        if contents.endswith(suffix.encode()):
            report.write_text(json.dumps({"error": f"Fixture rejects {suffix} dependency"}))
            raise SystemExit(2)
    if contents.endswith(b"concurrent"):
        (operation / "working.blend").write_bytes(contents + b" new edit")
    shutil.copyfile(root / "fixture-preview.glb", preview)
    proof = dict(
        blenderVersion="5.3.0", format=1, mode=request["mode"], autoexec="disabled",
        sourceHash=request["inputHash"], outputHash=request["outputHash"],
        previewHash=sha(preview.read_bytes()), choice="workbench", changedMaps=[{"fixture": True}],
        triangles=4, bones=2, geometryUvAndRigPreserved=True, otherMaterialGraphsPreserved=True,
        packedPbrVerified=True, reopened=True, previewIsRestPose=True, deformationQualityVerified=False,
        operationId=request["operationId"], targetObjects=request["targetObjects"],
        changedObjects=["Atelier_head"], packedOnlyVerified=True,
        protectedObjectsVerified=not contents.endswith(b"wrong-proof"),
    )
    report.write_text(json.dumps(proof))


if "--version" in sys.argv:
    print("Blender 5.3.0")
elif "--python" in sys.argv:
    engine(Path(sys.argv[-1]).resolve(strict=True))
else:
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("test_binary", type=Path)
    cli.add_argument("character_fixture", type=Path)
    cli.add_argument("before_index", type=Path)
    args = cli.parse_args()
    with tempfile.TemporaryDirectory() as td:
        root = Path(td).resolve()
        initial = json.loads(args.before_index.read_bytes())
        objects = args.character_fixture / "production-files"
        fixture(root, "project-WbAlpha12345", objects, initial)
        returned = initial["rig"]["returned"]
        preview = returned["versions"][returned["current"]]["preview"]["sha256"]
        shutil.copyfile(objects / f"{preview}.glb", root / "fixture-preview.glb")
        exe = root / "synthetic-blender"
        exe.write_text("#!/bin/sh\nexec python3 " + repr(str(Path(__file__).resolve())) + ' "$@"\n')
        exe.chmod(0o700)
        env = dict(os.environ, AF_MANAGED_WORKBENCH_FIXTURE=str(root), AETHERFLOW_BLENDER=str(exe))
        subprocess.run([str(args.test_binary.resolve()), "managed_workbench_submit_fixture", "--ignored",
                        "--test-threads=1", "--nocapture"], env=env, check=True)
        assert len((root / "fixture-engine.log").read_text().splitlines()) == 5, "retry reran audit"
