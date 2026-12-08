#!/usr/bin/env python3
"""Exercise the scoped stage-14 runner flow with a fake Blender adapter.

This does not launch Blender or validate the RNA implementation against real models.
"""
from contextlib import ExitStack
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import runpy
import sys
import tempfile
from types import ModuleType, SimpleNamespace as NS
import unittest
from unittest.mock import patch

from test_scoped_texture_policy import scenario

SCRIPT = Path(__file__).resolve().parents[1] / "src" / "production" / "stage14_texture.py"


def checksum(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def module(name, **exposed):
    m = ModuleType(name)
    vars(m).update(exposed)
    return m


def run_fixture(directory, targets=None, operation=None, reject_source=False):
    source = directory / "source.blend"
    changed = directory / "changed.blend"
    source.write_bytes(b"offline before fixture")
    changed.write_bytes(b"offline after fixture")
    request = directory / "args.json"
    report = directory / "audit.json"
    preview = directory / "result.glb"
    audit = dict(input=str(source), inputHash=checksum(source), output=str(changed),
                 outputHash=checksum(changed), report=str(report), preview=str(preview),
                 mode="workbench-scoped-audit", targetObjects=targets or ["head"],
                 operationId=operation if operation is not None else "a" * 64)
    request.write_text(json.dumps(audit))
    before, after, _ = scenario()
    events = []
    state = {"current": None}
    # The two nodes have the same binding/dimensions; only packed pixels differ.
    models = []
    for evidence in (before, after):
        raw = evidence["images"]["Head image"]["hash"].encode()
        image = NS(packed_file=NS(data=raw), source="FILE", size=[4, 4],
                   colorspace_settings=NS(name="sRGB"))
        node = NS(name="Image", outputs=[NS(links=[1])], image=image)
        material = NS(name="Skin", node_tree=NS(nodes=[node]), graph=deepcopy(
            evidence["objects"]["head"]["materials"][0]))
        shader = NS(inputs={"Base Color": NS(links=[node])})
        material.shader = shader
        head = NS(name="head", type="MESH", parent=None, matrix_world=[[1]], data=NS(materials=[material]),
                  hide_set=lambda hidden: None, select_set=lambda selected: None)
        models.append([head])

    def open_packed(path):
        i = 0 if path == source else 1
        events.append(("guarded-open", i))
        if reject_source and not i:
            raise ValueError("Linked Blender libraries rejected by fixture adapter.")
        state["current"] = i
        return models[i]

    def active_materials(meshes):
        assert state["current"] is not None
        events.append(("inspect", state["current"]))

    def export(**config):
        events.append(("export", state["current"]))
        Path(config["filepath"]).write_bytes(b"synthetic preview")
        return {"FINISHED"}

    mods = {
        "bpy": module("bpy", app=NS(version_string="5.3.0 synthetic"),
            ops=NS(object=NS(select_all=lambda **kw: None), export_scene=NS(gltf=export)),
            context=NS(view_layer=NS(update=lambda: None))),
        "scoped_texture_capture": module("scoped_texture_capture", open_packed=open_packed,
            evidence=lambda objects: (before, after)[state["current"]]),
        "stage13_verify": module("stage13_verify", active_materials=active_materials,
            inspect_skin=lambda objects: {"triangles": 1, "bones": 1},
            read_blend=lambda *args: (_ for _ in ()).throw(AssertionError("unprotected open")),
            sha=checksum),
        "guided_surface_tools": module("guided_surface_tools", group_surface_signature=lambda o: "same",
            rig_signature=lambda o: "same"),
        "preservation_fingerprint": module("preservation_fingerprint",
            material_graph_snapshot=lambda material, _: deepcopy(material.graph)),
        "texture_graph": module("texture_graph", color_image=lambda link: link,
            surface_shader=lambda material: material.shader, tangent_map=lambda link: None),
    }
    with ExitStack() as stack:
        stack.enter_context(patch.dict(sys.modules, mods))
        stack.enter_context(patch.object(sys, "argv", [str(SCRIPT), "--", str(request)]))
        try:
            runpy.run_path(str(SCRIPT), run_name="__main__")
        except ValueError:
            pass
    return json.loads(report.read_text()), events


class ScopedRunner(unittest.TestCase):
    def fixture(self, **params):
        with tempfile.TemporaryDirectory() as work:
            return run_fixture(Path(work), **params)

    def test_scoped_report_binds_operation_and_protects_before_exporting(self):
        proof, events = self.fixture()
        self.assertEqual(proof["operationId"], "a" * 64)
        self.assertEqual(proof["targetObjects"], ["head"])
        self.assertEqual(proof["changedObjects"], ["head"])
        self.assertTrue(proof["packedOnlyVerified"] and proof["protectedObjectsVerified"])
        self.assertEqual(events, [("guarded-open", 0), ("inspect", 0),
                                  ("guarded-open", 1), ("inspect", 1), ("export", 1)])

    def test_dependency_refusal_precedes_pixels_and_export(self):
        proof, events = self.fixture(reject_source=True)
        self.assertIn("Linked Blender libraries", proof["error"])
        self.assertEqual(events, [("guarded-open", 0)])

    def test_wrong_scope_never_exports(self):
        proof, events = self.fixture(targets=["missing"])
        self.assertIn("Every declared target", proof["error"])
        self.assertNotIn(("export", 1), events)
        proof, events = self.fixture(operation="not-the-operation")
        self.assertIn("exact Workbench operation ID", proof["error"])
        self.assertEqual(events, [])


class CaptureAdapter(unittest.TestCase):
    def test_preflight_rejects_before_fingerprint_or_view_layer_update(self):
        events = []
        data = NS(node_groups=[], materials=[], worlds=[], lights=[], fonts=[],
                  libraries=[], images=[], objects=[], texts=[])
        preferences = NS(filepaths=NS(use_scripts_auto_execute=True))

        def opening(**kw):
            self.assertFalse(kw["load_ui"])
            self.assertFalse(preferences.filepaths.use_scripts_auto_execute)
            events.append("open")

        fake = module("bpy", data=data,
            context=NS(preferences=preferences, view_layer=NS(update=lambda: events.append("update")),
                       scene=NS(objects=[])), ops=NS(wm=NS(open_mainfile=opening)))
        deps = {
            "bpy": fake,
            "preservation_fingerprint": module("preservation_fingerprint",
                clear_image_fingerprint_cache=lambda: events.append("clear")),
            "workbench_audit": module("workbench_audit", capture_loaded=lambda _: events.append("capture"),
                                      graph=lambda obj: {}),
        }
        with patch.dict(sys.modules, deps):
            adapter = runpy.run_path(str(SCRIPT.with_name("scoped_texture_capture.py")))
            for field, bad in [
                ("libraries", [object()]),
                ("images", [NS(name="External", type="IMAGE", source="FILE",
                              users=1, packed_file=None, packed_files=[])]),
                ("texts", [object()]),
            ]:
                with self.subTest(field=field):
                    events.clear()
                    setattr(data, field, bad)
                    with self.assertRaises(ValueError):
                        adapter["open_packed"]("fixture.blend")
                    self.assertEqual(events, ["open"])
                    setattr(data, field, [])
            events.clear()
            self.assertEqual(adapter["open_packed"]("fixture.blend"), [])
            self.assertEqual(events, ["open", "clear", "update"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
