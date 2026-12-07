#!/usr/bin/env python3
"""Verify all-or-none native color and depth return through Rust MCP stdio."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import random
import struct
import tempfile
import zlib

from smoke_color_view_mcp import CHAR, FRONT, BACK, REVISION, fixture
from smoke_rig_handoff_mcp import emit, inventory, sha
from smoke_unity_draft_mcp import Client

TOOL = "guided_view_batch_stage"
SINGLE = "guided_color_view_stage"
DEPTH = "depth-body-front"


def make_png(path, width, height, color_type, scanlines, level=6):
    def chunk(name, body):
        return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(
        b"IHDR", struct.pack(">IIBBBBB", width, height, 8, color_type, 0, 0, 0)
    ) + chunk(b"IDAT", zlib.compress(scanlines, level)) + chunk(b"IEND", b""))


def view(slot, path):
    return dict(slot=slot, fileName=path.name, expectedSha256=sha(path.read_bytes()))


def request(client, args, failure=None):
    raw = client.rpc("tools/call", {"name": TOOL, "arguments": args})
    envelope = json.loads(raw["content"][0]["text"])
    assert raw["isError"] == bool(failure) and envelope["ok"] != bool(failure), envelope
    assert "production-files" not in json.dumps(envelope) and '"path"' not in json.dumps(envelope)
    if failure:
        assert failure in envelope["error"]["message"], envelope
    return envelope.get("data")


def batch(single, views):
    return {k: v for k, v in single.items() if k not in ("slot", "fileName", "expectedSha256")} | {"views": views}


def run(binary, parent):
    alpha, beta = parent / "alpha", parent / "beta"
    ax, ar, av, alt = fixture(alpha, "project-ViewBatchOne", (22, 38, 84))
    bx, br, bv, _ = fixture(beta, "project-ViewBatchTwo", (82, 21, 54))
    depth = av.with_name("Depth.png")
    make_png(depth, 128, 64, 0, (b"\x00" + bytes(range(20, 148))) * 64)
    good = batch(ax, [view(FRONT, av), view(DEPTH, depth)])
    base_b = inventory(beta)
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        advertised = next(t for t in a.rpc("tools/list")["tools"] if t["name"] == TOOL)
        assert not advertised["inputSchema"]["properties"]["views"]["items"]["additionalProperties"]
        initial = a.call("guided_workflow_get", {"id": CHAR})
        meta = initial["viewBatchReturn"]
        assert meta["maxItems"] == 8 and meta["maxInputBytes"] == 64 * 1024 * 1024
        assert len(meta["emptySlots"]) == 16 and {FRONT, DEPTH} <= set(meta["emptySlots"])
        assert meta["expectedSourceSha256s"] == ax["expectedSourceSha256s"]
        base_a = inventory(alpha)
        request(b, good, "does not match this session")
        request(a, good | {"expectedRevision": REVISION - 1}, "revision changed")
        request(a, good | {"expectedSourceSha256s": list(reversed(ax["expectedSourceSha256s"]))},
                "saved source binding changed")
        request(a, good | {"views": []}, "1 to 8")
        request(a, good | {"views": good["views"] * 5}, "1 to 8")
        request(a, good | {"views": [good["views"][0]] * 2}, "cannot appear twice")
        request(a, good | {"views": [good["views"][0], view("mesh-body", depth)]},
                "exact color or depth")
        request(a, good | {"views": [good["views"][0], good["views"][1] | {"approve": True}]},
                "Invalid view batch staging arguments")
        request(a, good | {"views": [good["views"][0], good["views"][1] | {"fileName": "../Depth.png"}]},
                "plain file name")
        request(a, batch(ax, [view(FRONT, av), view(DEPTH, alt)]), "non-flat grayscale")
        assert inventory(alpha) == base_a and inventory(beta) == base_b

        broken = av.with_name("Broken.png")
        broken.write_bytes(depth.read_bytes()[:33])
        snapshot = inventory(alpha)
        request(a, batch(ax, [view(FRONT, av), view(DEPTH, broken)]), "must decode")
        assert inventory(alpha) == snapshot
        broken.unlink()
        checked = depth.read_bytes()
        make_png(depth, 128, 64, 0, (b"\x00" + bytes(range(40, 168))) * 64)
        snapshot = inventory(alpha)
        request(a, good, "SHA-256 does not match")
        assert inventory(alpha) == snapshot
        depth.write_bytes(checked)
        if os.name == "posix":
            alias = av.with_name("Alias.png")
            alias.symlink_to(bv)
            snapshot = inventory(alpha)
            request(a, batch(ax, [view(FRONT, av), dict(slot=DEPTH, fileName=alias.name,
                          expectedSha256=good["views"][1]["expectedSha256"])]),
                    "not a regular project-local copy")
            assert inventory(alpha) == snapshot and inventory(beta) == base_b
            alias.unlink()
        assert inventory(alpha) == base_a

        # All three are independently legal, actually decoded by the single
        # channel in the isolated Beta project after the aggregate rejection.
        large = []
        rgb_size = 2800
        for i in range(3):
            path = av.with_name(f"Large{i}.png")
            rng = random.Random(12 + i)
            scanlines = b"".join(b"\x00" + rng.randbytes(rgb_size * 3) for _ in range(rgb_size))
            make_png(path, rgb_size, rgb_size, 2, scanlines, 0)
            large.append(path)
        del scanlines
        limits = [p.stat().st_size for p in large]
        assert all(size < 32 * 1024 * 1024 for size in limits)
        assert sum(limits[:2]) <= meta["maxInputBytes"] < sum(limits)
        slots = [FRONT, BACK, "reference-head-front"]
        snapshot = inventory(alpha)
        request(a, batch(ax, [view(s, p) for s, p in zip(slots, large)]), "64 MiB total")
        assert inventory(alpha) == snapshot and inventory(beta) == base_b
        assert a.call("guided_workflow_get", {"id": CHAR}) == initial
        for i, (slot, path) in enumerate(zip(slots, large)):
            copy = bv.with_name(path.name)
            copy.write_bytes(path.read_bytes())
            assert b.call(SINGLE, bx | view(slot, copy) | {
                "expectedRevision": REVISION + i
            })["revision"] == REVISION + i + 1
            copy.unlink()
            path.unlink()
        assert inventory(alpha) == base_a
        after_b = inventory(beta)

        response = request(a, good)
        assert response["projectId"] == ax["projectId"] and response["characterId"] == CHAR
        assert response["revision"] == REVISION + 1 and response["stage"] == "views"
        assert not response["reviewApproved"] and not response["stageAdvanced"]
        assert response["byteVerification"] == "sha256Matched"
        after = a.call("guided_workflow_get", {"id": CHAR})
        assert list(v["slot"] for v in response["views"]) == [FRONT, DEPTH]
        assert after["completed"] == 1 and set(after["fileVersions"]) == {FRONT, DEPTH}
        after_a = inventory(alpha)
        paths = {ar.relative_to(alpha).as_posix(), ".characters.lock",
                 (ar.parent / ".production.lock").relative_to(alpha).as_posix(),
                 (ar.parent / "production-files").relative_to(alpha).as_posix()}
        for entry, input_path in zip(response["views"], (av, depth)):
            assert after["fileVersions"][entry["slot"]] == [entry["artifact"]]
            managed = ar.parent / "production-files" / (entry["artifact"]["sha256"] + ".png")
            assert managed.read_bytes() == input_path.read_bytes()
            paths.add(managed.relative_to(alpha).as_posix())
        assert {k for k in (base_a.keys() | after_a.keys()) if base_a.get(k) != after_a.get(k)} <= paths
        request(a, good, "revision changed")
        request(a, batch(ax, [view(BACK, alt), view(FRONT, alt)]) | {
            "expectedRevision": after["revision"]
        }, "occupied")
        assert inventory(alpha) == after_a and inventory(beta) == after_b

        # A late object-store failure can leave an unbound blob, never a
        # partial index: deliberately supply an invalid managed destination.
        late = depth.with_name("DepthBack.png")
        make_png(late, 128, 64, 0, (b"\x00" + bytes(range(35, 163))) * 64)
        dest = ar.parent / "production-files" / (sha(late.read_bytes()) + ".png")
        dest.write_bytes(b"intentionally broken managed object")
        saved_index = ar.read_bytes()
        request(a, batch(ax, [view(BACK, alt), view("depth-body-back", late)]) | {
            "expectedRevision": after["revision"]
        }, "Could not publish")
        assert ar.read_bytes() == saved_index
        assert a.call("guided_workflow_get", {"id": CHAR}) == after
        assert dest.read_bytes() == b"intentionally broken managed object"
        dest.unlink()

        with Client(binary, alpha) as other, ThreadPoolExecutor(2) as pool:
            rev = after["revision"]
            l = pool.submit(a.rpc, "tools/call", {"name": TOOL, "arguments":
                            batch(ax, [view(BACK, alt), view("depth-body-back", late)])
                            | {"expectedRevision": rev}})
            r = pool.submit(other.rpc, "tools/call", {"name": SINGLE, "arguments":
                            ax | view(BACK, av) | {"expectedRevision": rev}})
            batch_result, single_result = l.result(), r.result()
            assert sorted([batch_result["isError"], single_result["isError"]]) == [False, True]
        final = a.call("guided_workflow_get", {"id": CHAR})
        assert final["revision"] == after["revision"] + 1 and final["completed"] == 1
        assert set(final["fileVersions"]) == ({FRONT, DEPTH, BACK}
                                              | (set() if batch_result["isError"] else {"depth-body-back"}))
        assert inventory(beta) == after_b
    with Client(binary, alpha) as a:
        assert a.call("guided_workflow_get", {"id": CHAR}) == final
    print("QA-PASS: color and depth together; separately legal aggregate overflow; bad last image; "
          "I/O refusal without index publication; two projects and concurrent single/batch writers")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("--scratch", type=Path)
    args = cli.parse_args()
    with tempfile.TemporaryDirectory(prefix="native-view-batch-", dir=args.scratch) as root:
        run(args.binary.resolve(strict=True), Path(root))
