#!/usr/bin/env python3
"""Real Rust stdio QA for a synthetic ZIP containing genuine local GLB models."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
import random
from pathlib import Path
import stat
import struct
import tempfile
import zipfile

from smoke_color_view_mcp import CHAR
from smoke_mesh_pair_mcp import digest, file_input, inventory, setup
from smoke_unity_draft_mcp import Client

LIST = "guided_mesh_zip_list"
STAGE = "guided_mesh_zip_stage"
HEAD = "exports/Head.glb"
BODY = "exports/Body.GLB"


def pack(path, head, body, compression=zipfile.ZIP_STORED, extra=None):
    with zipfile.ZipFile(path, "w", compression=compression) as z:
        z.mkdir("exports/")
        z.write(head, HEAD)
        z.write(body, BODY)
        z.writestr("exports/Readme.txt", "Intentionally not a model.")
        if extra:
            extra(z)


def args_for(base, path, head, body):
    list_args = {k: v for k, v in base.items() if k not in ("head", "body")}
    list_args["archive"] = file_input(path)
    stage_args = list_args | {
        "head": dict(entryName=HEAD, expectedSha256=digest(head)),
        "body": dict(entryName=BODY, expectedSha256=digest(body)),
    }
    return list_args, stage_args


def call(client, tool, args, failure=None):
    raw = client.rpc("tools/call", {"name": tool, "arguments": args})
    payload = json.loads(raw["content"][0]["text"])
    assert raw["isError"] == bool(failure) and payload["ok"] != bool(failure), payload
    assert "production-files" not in json.dumps(payload) and '"path"' not in json.dumps(payload)
    if failure:
        assert failure in payload["error"]["message"], payload
        return None
    return payload["data"]


def bad_crc(path):
    data = bytearray(path.read_bytes())
    cursor = struct.unpack_from("<I", data, len(data) - 6)[0]
    while data[cursor:cursor + 4] == b"PK\x01\x02":
        n, x, c = struct.unpack_from("<HHH", data, cursor + 28)
        if data[cursor + 46:cursor + 46 + n] == BODY.encode():
            local = struct.unpack_from("<I", data, cursor + 42)[0]
            checksum = struct.unpack_from("<I", data, cursor + 16)[0] ^ 1
            struct.pack_into("<I", data, cursor + 16, checksum)
            struct.pack_into("<I", data, local + 14, checksum)
            path.write_bytes(data)
            return
        cursor += 46 + n + x + c
    raise AssertionError("body entry was not present")


def link_entry(z):
    entry = zipfile.ZipInfo("exports/Link.glb")
    entry.create_system = 3
    entry.external_attr = (stat.S_IFLNK | 0o777) << 16
    z.writestr(entry, "Body.GLB")


def run(binary, parent, fixture, real_head, real_body, small_head, small_body):
    alpha, beta = parent / "alpha", parent / "beta"
    q1, i1, h1, b1 = setup(alpha, "project-ZipPairAlpha", fixture, real_head, real_body)
    q2, i2, h2, b2 = setup(beta, "project-ZipPairBetaa", fixture, small_head, small_body)
    za, zb = h1.with_name("Return.zip"), h2.with_name("Return.zip")
    pack(za, h1, b1)
    pack(zb, h2, b2, zipfile.ZIP_DEFLATED)
    la, qa = args_for(q1, za, h1, b1)
    lb, qb = args_for(q2, zb, h2, b2)
    # No separate GLB files in the inbox. The API must handle the ZIP alone.
    for path in (h1, b1, h2, b2):
        path.unlink()
    pre_a, pre_b = inventory(alpha), inventory(beta)
    with Client(binary, alpha) as a, Client(binary, beta) as b:
        tools = {t["name"]: t for t in a.rpc("tools/list")["tools"]}
        assert tools[LIST]["annotations"]["readOnlyHint"]
        assert not tools[STAGE]["annotations"]["readOnlyHint"]
        for client, query, pair, archive in [(a, la, qa, za), (b, lb, qb, zb)]:
            names = call(client, LIST, query)
            assert names["archiveSha256"] == digest(archive)
            assert names["entryByteVerification"] == "notChecked"
            assert {x["entryName"] for x in names["entries"]} == {HEAD, BODY}
            assert all("sha256" not in x for x in names["entries"])
            verified = call(client, LIST, query | {"entryNames": [HEAD, BODY]})
            assert verified["entryByteVerification"] == "lengthAndCrcChecked"
            assert [x["sha256"] for x in verified["entries"]] == [
                pair["head"]["expectedSha256"], pair["body"]["expectedSha256"]
            ]
        assert inventory(alpha) == pre_a and inventory(beta) == pre_b
        call(b, LIST, la, "does not match this session")
        call(b, STAGE, qb | {"expectedRevision": 18}, "revision changed")
        call(b, STAGE, qb | {"expectedSourceSha256s": ["1" * 64]}, "source binding changed")
        call(b, LIST, lb | {"archive": lb["archive"] | {"fileName": "../Return.zip"}}, "plain ZIP file name")
        call(b, LIST, lb | {"archive": lb["archive"] | {"expectedSha256": "0" * 64}}, "ZIP SHA-256")
        call(b, LIST, lb | {"entryNames": [HEAD, HEAD]}, "distinct ZIP entry names")
        call(b, STAGE, qb | {"body": qb["head"]}, "distinct GLB entries")
        call(b, STAGE, qb | {"body": qb["body"] | {"entryName": "exports/body.glb"}}, "not found")
        call(b, STAGE, qb | {"body": qb["body"] | {"expectedSha256": "0" * 64}}, "member SHA-256")
        assert inventory(beta) == pre_b

        bad = zb.with_name("Bad.zip")
        bad_model = parent / "NotGLB.glb"
        bad_model.write_text("not a binary model", encoding="utf-8")
        pack(bad, small_head, bad_model)
        _, bad_query = args_for(q2, bad, small_head, bad_model)
        before = inventory(beta)
        call(b, STAGE, bad_query, "body entry must be a readable self-contained GLB")
        assert inventory(beta) == before
        for extra in (
            lambda z: z.writestr("../Escape.glb", "not read"),
            lambda z: z.writestr("exports/head.GLB", "case collision"),
            link_entry,
        ):
            pack(bad, small_head, small_body, extra=extra)
            bad_list, bad_query = args_for(q2, bad, small_head, small_body)
            before = inventory(beta)
            for tool, req in ((LIST, bad_list), (STAGE, bad_query)):
                call(b, tool, req, "unsafe, linked, or duplicate entry")
            assert inventory(beta) == before
        pack(bad, small_head, small_body)
        bad_crc(bad)
        bad_list, bad_query = args_for(q2, bad, small_head, small_body)
        assert call(b, LIST, bad_list)["entryByteVerification"] == "notChecked"
        before = inventory(beta)
        call(b, STAGE, bad_query, "length or CRC")
        assert inventory(beta) == before
        bad.unlink()
        # Limits are checked independently of invalid model data.
        with bad.open("wb") as file:
            file.truncate(192 * 1024 * 1024 + 1)
        call(b, LIST, lb | {"archive": {"fileName": bad.name, "expectedSha256": "0" * 64}},
             "192 MiB archive limit")
        bad.unlink()
        with zipfile.ZipFile(bad, "w", compression=zipfile.ZIP_DEFLATED) as z:
            rng = random.Random(58)
            for name in (HEAD, BODY):
                with z.open(name, "w") as member:
                    for _ in range(800):
                        member.write(rng.randbytes(4096) + bytes(126976))
        # 100 MiB apiece, well inside the allowed per-entry ratio and an
        # input archive far below its own cap. The selected total fails.
        assert bad.stat().st_size < 32 * 1024 * 1024
        size_args = qb | {"archive": file_input(bad)}
        before = inventory(beta)
        call(b, STAGE, size_args, "192 MiB total expanded")
        assert inventory(beta) == before
        bad.unlink()
        if os.name == "posix":
            alias = zb.with_name("Linked.zip")
            for link in (os.symlink, os.link):
                link(za, alias)
                before = inventory(beta)
                call(b, LIST, lb | {"archive": la["archive"] | {"fileName": alias.name}}, "not a regular project-local copy")
                assert inventory(beta) == before
                alias.unlink()
        assert inventory(beta) == pre_b and inventory(alpha) == pre_a

        applied_a = call(a, STAGE, qa)
        with Client(binary, beta) as other, ThreadPoolExecutor(2) as pool:
            calls = [pool.submit(c.rpc, "tools/call", {"name": STAGE, "arguments": qb})
                     for c in (b, other)]
            raced = [f.result() for f in calls]
        assert sorted(x["isError"] for x in raced) == [False, True], raced
        applied_b = json.loads(next(x for x in raced if not x["isError"])["content"][0]["text"])["data"]
        for c, root, index, reply, req, before in [
            (a, alpha, i1, applied_a, qa, pre_a), (b, beta, i2, applied_b, qb, pre_b)
        ]:
            assert reply["stage"] == "receive-mesh" and reply["revision"] == 20
            assert reply["archiveSha256"] == req["archive"]["expectedSha256"]
            assert not reply["reviewApproved"] and not reply["stageAdvanced"]
            state = c.call("guided_workflow_get", {"id": CHAR})
            allowed = {".characters.lock", f"characters/{CHAR}/.production.lock",
                       f"characters/{CHAR}/production.json"}
            for model, role in zip(reply["models"], ("head", "body")):
                art = model["artifact"]
                assert art["sha256"] == req[role]["expectedSha256"]
                assert state["fileVersions"]["mesh-" + role] == [art]
                member = index.parent / "production-files" / (art["sha256"] + ".glb")
                assert digest(member) == art["sha256"]
                allowed.add(member.relative_to(root).as_posix())
            after = inventory(root)
            assert {k for k in before.keys() | after.keys() if before.get(k) != after.get(k)} <= allowed
            call(c, STAGE, req | {"expectedRevision": 20}, "Both mesh slots must be empty")
            assert inventory(root) == after
    with Client(binary, alpha) as c:
        assert c.call("guided_workflow_get", {"id": CHAR})["completed"] == 4
    print("QA-PASS: stored real R16 ZIP and Deflate ZIP, exact names and selected hashes, "
          "bad second member/CRC/links/duplicates/traversal, own limits, two projects, no automatic approval")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary", type=Path)
    cli.add_argument("fixture", type=Path)
    cli.add_argument("models", nargs=4, type=Path)
    cli.add_argument("--scratch", type=Path)
    args = cli.parse_args()
    with tempfile.TemporaryDirectory(prefix="native-mesh-zip-", dir=args.scratch) as root:
        run(args.binary.resolve(strict=True), Path(root), args.fixture, *args.models)
