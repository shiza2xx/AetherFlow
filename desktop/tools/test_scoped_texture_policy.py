#!/usr/bin/env python3
"""Test native scoped Blender Workbench policy with synthetic scene evidence."""
from copy import deepcopy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src" / "production"))
from scoped_texture_policy import compare, exact_targets, packed_environment


def graph(material, image, payload):
    return {"name": material, "nodes": [{"index": 0, "name": "Image",
             "image": {"name": image, "size": [4, 4], "colorspace": "sRGB", "source": "FILE",
                       "packed": True, "channels": 4, "payloadSHA256": payload}}], "links": [[0, 1]]}


def object_row(material, image, payload):
    return {"type": "MESH", "mesh": {"geometry": "original", "UV": "original"},
            "world": [0.0, 0.0, 0.0], "materials": [graph(material, image, payload)],
            "dataMaterials": [graph(material, image, payload)], "constraints": [],
            "weights": {"hash": "unchanged"}, "materialSlotLinks": ["DATA"]}


def scenario():
    head = object_row("Skin", "Head image", "a")
    shirt = object_row("Cloth", "Shirt image", "b")
    before = {
        "objects": {"head": head, "shirt": shirt, "rig": {"type": "ARMATURE", "pose": 0}},
        "activeMeshes": {"head", "shirt"}, "activeScene": "Scene",
        "sceneMembership": {"Scene": ["head", "rig", "shirt"]}, "animation": {"action": "same"},
        "images": {"Head image": {"hash": "a", "colorspace": "sRGB"},
                   "Shirt image": {"hash": "b", "colorspace": "sRGB"}},
        "imageBindings": {"Head image": {("Skin", 0)}, "Shirt image": {("Cloth", 0)}},
        "users": {
            ("Image", "Head image"): {("ShaderNodeTree", "Nested")},
            ("ShaderNodeTree", "Nested"): {("Material", "Skin")},
            ("Material", "Skin"): {("Mesh", "visible head")},
            ("Mesh", "visible head"): {("Object", "head")},
        },
    }
    after = deepcopy(before)
    after["objects"]["head"] = object_row("Skin", "Head image", "c")
    after["images"]["Head image"]["hash"] = "c"
    changes = [{"before": {"material": "Skin", "index": 0, "channel": "base-color"},
                "after": {"material": "Skin", "index": 0, "channel": "base-color"},
                "imageBefore": "Head image", "imageAfter": "Head image"}]
    return before, after, changes


class ScopedAudit(unittest.TestCase):
    def test_correct_declared_texture_passes_without_modifying_evidence(self):
        a, b, changes = scenario()
        snapshot = deepcopy((a, b, changes))
        self.assertEqual(compare(a, b, ["head"], changes), ["head"])
        self.assertEqual((a, b, changes), snapshot)

    def test_unknown_non_mesh_duplicate_or_other_scene_are_invalid_targets(self):
        a, b, changes = scenario()
        for targets in (["missing"], ["rig"], ["head", "head"], [], [" head"]):
            with self.subTest(targets=targets), self.assertRaises(ValueError):
                compare(a, b, targets, changes)
        a["activeMeshes"].remove("head")
        b["activeMeshes"].remove("head")
        with self.assertRaisesRegex(ValueError, "Every declared target"):
            compare(a, b, ["head"], changes)

    def test_off_target_properties_membership_and_animation_are_protected(self):
        for mutant in (
            lambda b: b["objects"]["shirt"]["mesh"].update(geometry="different"),
            lambda b: b["objects"]["rig"].update(pose=1),
            lambda b: b["objects"]["head"]["weights"].update(hash="different"),
            lambda b: b["objects"]["head"]["materials"][0]["links"].append([1, 2]),
            lambda b: b["objects"]["head"]["materials"][0]["nodes"][0]["image"].update(size=[2, 4]),
            lambda b: b["objects"]["head"].update(materialSlotLinks=["OBJECT"]),
            lambda b: b["objects"].pop("shirt"),
            lambda b: b["sceneMembership"].update(Scene=["head"]),
            lambda b: b["animation"].update(action="different"),
        ):
            a, b, changes = scenario()
            mutant(b)
            with self.subTest(mutant=mutant), self.assertRaises(ValueError):
                compare(a, b, ["head"], changes)

    def test_shared_material_consumers_are_checked_even_if_object_snapshot_matches(self):
        a, b, changes = scenario()
        for snapshot in (a, b):
            snapshot["users"][("Mesh", "visible head")].add(("Object", "shirt"))
        with self.assertRaisesRegex(ValueError, "use Material Skin"):
            compare(a, b, ["head"], changes)

    def test_indirect_shared_image_and_unknown_consumer_are_rejected(self):
        for consumer in (("Material", "Cloth"), ("World", "Outdoor")):
            a, b, changes = scenario()
            for snapshot in (a, b):
                snapshot["users"][("ShaderNodeTree", "Nested")].add(consumer)
                snapshot["users"][("Material", "Cloth")] = {("Object", "shirt")}
            with self.subTest(consumer=consumer), self.assertRaisesRegex(ValueError, "use Image"):
                compare(a, b, ["head"], changes)

    def test_in_place_image_cannot_touch_other_socket_even_on_same_target(self):
        a, b, changes = scenario()
        b["imageBindings"]["Head image"].add((None, 8))
        with self.assertRaisesRegex(ValueError, "protected or indirect socket"):
            compare(a, b, ["head"], changes)

    def test_rebinding_one_target_does_not_forbid_unchanged_old_image_sharing(self):
        a, b, changes = scenario()
        for snapshot in (a, b):
            snapshot["users"][("Image", "Head image")].add(("Material", "Cloth"))
            snapshot["users"][("Material", "Cloth")] = {("Object", "shirt")}
        b["images"]["Head image"]["hash"] = "a"
        b["images"]["Target-only image"] = {"hash": "c", "colorspace": "sRGB"}
        b["imageBindings"]["Target-only image"] = {("Skin", 0)}
        b["users"][("Image", "Target-only image")] = {("Material", "Skin")}
        b["objects"]["head"] = object_row("Skin", "Target-only image", "c")
        changes[0]["imageAfter"] = "Target-only image"
        self.assertEqual(compare(a, b, ["head"], changes), ["head"])

    def test_unrelated_packed_image_changes_are_rejected(self):
        a, b, changes = scenario()
        b["images"]["Shirt image"]["hash"] = "new"
        with self.assertRaisesRegex(ValueError, "undeclared packed image"):
            compare(a, b, ["head"], changes)

    def test_preflight_rejects_linked_unpacked_external_and_multitile_sources(self):
        packed = {"name": "Map", "type": "IMAGE", "source": "FILE",
                  "packed": True, "packedCount": 1, "users": 1}
        packed_environment([], False, [packed])
        for libraries, external, image, instances in [
            (["library.blend"], False, packed, False),
            ([], True, packed, False),
            ([], False, dict(packed, packed=False), False),
            ([], False, dict(packed, packedCount=2), False),
            ([], False, dict(packed, source="TILED"), False),
            ([], False, packed, True),
        ]:
            with self.subTest(image=image), self.assertRaises(ValueError):
                packed_environment(libraries, external, [image], instances)


if __name__ == "__main__":
    unittest.main(verbosity=2)
