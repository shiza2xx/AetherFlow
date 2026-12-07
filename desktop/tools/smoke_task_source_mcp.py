#!/usr/bin/env python3
"""Verify task source membership, file integrity and project scope over stdio."""
import argparse
import json
from pathlib import Path
import tempfile

from smoke_gallery_import_mcp import emit
from smoke_project_mcp import png
from smoke_task_concept_mcp import configure_gallery, TARGET, DECOY, FOREIGN, archive_for_test
from smoke_task_production_mcp import fixture
from smoke_unity_draft_mcp import Client, snapshot


def remove_from_concept(root, cid, digest):
    index = root / "gallery.json"
    data = json.loads(index.read_bytes())
    item = next(c for c in data["gallery"]["concepts"] if c["id"] == cid)
    image = next(i for i in item["images"] if i["sha256"] == digest)
    item["images"].remove(image)
    item["revision"] += 1
    tmp = index.with_suffix(".tmp")
    emit(tmp, data)
    tmp.replace(index)


def run(binary, parent):
    alpha, beta = parent / "alpha", parent / "beta"
    pa = fixture(alpha, "A", "Northern Workshop", [("character-Alpha1","Aster")])
    pb = fixture(beta, "B", "Southern Workshop", [("character-Beta01","Juniper")])
    inbox = configure_gallery(alpha, [(DECOY,"Same original held independently",False),
                                      (TARGET,"Exact task concept",False)])
    foreign = configure_gallery(beta, [(FOREIGN,"Second project source",False)])

    def attach(client, project, cid, rev):
        return client.call("gallery_import",dict(projectId=project,conceptId=cid,
                        expectedRevision=rev,files=["view.png"]))["concept"]

    with Client(binary, alpha) as a, Client(binary, beta) as b:
        assert "task_pin_source" in {t["name"] for t in a.rpc("tools/list")["tools"]}
        png(inbox/"view.png",(164,65,21))
        shared = attach(a, pa, DECOY, 1)
        image_a = attach(a, pa, TARGET, 1)["images"][0]
        assert image_a == shared["images"][0]
        png(inbox/"view.png",(22,76,151))
        both = attach(a, pa, TARGET, 2)
        assert [i["name"] for i in both["images"]] == ["view.png","view.png"]
        image_b = both["images"][1]
        assert image_a["sha256"] != image_b["sha256"]
        png(foreign/"view.png",(100,130,90))
        other_image = attach(b, pb, FOREIGN, 1)["images"][0]
        gate=a.call("task_create",{"name":"Approve reference"})
        task=a.call("task_create",{"name":"Fit outfit","data":{"dependencies":[gate["id"]],
                    "progress":37,"checklist":[{"name":"Keep checklist","completed":True}]}})
        link = a.call("task_link_concept",dict(projectId=pa,id=task["id"],conceptId=TARGET,
                                               expectedRevision=task["revision"]))
        other=b.call("task_create",{"name":"Fit outfit"})
        b.call("task_link_concept",dict(projectId=pb,id=other["id"],conceptId=FOREIGN,
                                       expectedRevision=other["revision"]))
        args=dict(projectId=pa,id=task["id"],conceptId=TARGET,expectedRevision=link["revision"],
                  conceptRevision=both["revision"],imageSha256=image_a["sha256"])
        read=dict(kind="task",id=task["id"])
        sa,sb=snapshot(alpha),snapshot(beta)
        b.call("task_pin_source", args, fail="project does not match")
        a.call("task_pin_source", args | {"conceptId":DECOY}, fail="not linked")
        a.call("task_pin_source", args | {"imageSha256":other_image["sha256"]}, fail="not attached")
        a.call("task_pin_source", args | {"imageSha256":"view.png"}, fail="exact source SHA-256")
        a.call("task_pin_source", args | {"conceptRevision":1}, fail="concept changed")
        a.call("task_pin_source", args | {"expectedRevision":task["revision"]}, fail="plan changed")
        assert snapshot(alpha)==sa and snapshot(beta)==sb
        pinned=a.call("task_pin_source",args)
        assert pinned["data"] == link["data"] | {"sourceImageSha256": image_a["sha256"]}
        assert {k:v for k,v in snapshot(alpha).items() if k != "plan.json"} == {
               k:v for k,v in sa.items() if k != "plan.json"}
        ctx=a.call("plan_get_context",read)
        assert ctx["productionBlocker"] and ctx["productionSource"]["state"]=="verified"
        assert ctx["productionSource"]["imageSha256"]==image_a["sha256"]
        renamed=a.call("reference_update",dict(id=TARGET,expectedRevision=both["revision"],
                       name="Gate study",data={"description":"Renamed metadata only"}))
        assert renamed["revision"]==both["revision"]+1
        assert a.call("plan_get_context",read)["productionSource"]["state"]=="verified"

        before_detach=(alpha/"gallery.json").read_bytes()
        archive_for_test(alpha,TARGET)
        assert "archived" in a.call("plan_get_context",read)["productionSource"]["reason"]
        (alpha/"gallery.json").write_bytes(before_detach)
        remove_from_concept(alpha,TARGET,image_a["sha256"])
        media=alpha/"gallery-media"
        original_a=media/(image_a["sha256"]+".png")
        preview_a=media/(image_a["sha256"]+".preview.png")
        assert original_a.is_file() and preview_a.is_file()
        assert next(row for row in a.call("reference_list") if row["id"]==DECOY)["images"] == [image_a]
        assert "not attached" in a.call("plan_get_context",read)["productionSource"]["reason"]
        version=renamed["revision"]+1
        args |= {"expectedRevision":pinned["revision"],"conceptRevision":version,"imageSha256":image_b["sha256"]}
        pinned=a.call("task_pin_source",args)
        for file in (media/(image_b["sha256"]+".png"),media/(image_b["sha256"]+".preview.png")):
            before=file.read_bytes()
            updated=before[:-1]+bytes([before[-1]^1])
            file.write_bytes(updated)
            failed=a.call("plan_get_context",read)["productionSource"]
            assert failed["state"]=="blocked" and "sha-256" in failed["reason"].lower(),failed
            file.write_bytes(before)
        assert snapshot(beta)==sb
    with Client(binary,alpha) as a, Client(binary,beta) as b:
        assert a.call("plan_get_context",read)["productionSource"]["imageSha256"] == image_b["sha256"]
        assert not b.call("plan_get_context",read)["found"]
        changed=a.call("task_link_concept",dict(projectId=pa,id=task["id"],conceptId=DECOY,
                                                expectedRevision=pinned["revision"]))
        assert changed["data"]["sourceImageSha256"] is None
        a.call("task_link_concept",dict(projectId=pa,id=task["id"],conceptId=TARGET,
                                       expectedRevision=changed["revision"]))
        # Reinstall exact concept membership for the fresh UI test.
        (alpha/"gallery.json").write_bytes(before_detach)
    emit(parent/"verified-ids.json",{"project":pa,"task":task["id"],"first":image_a["sha256"],
                                      "second":image_b["sha256"],"concept":TARGET})
    print("PASS: stdio verifies source and preview, rejects missing membership despite shared bytes, survives metadata edits and restart, preserves task and other projects.")


if __name__ == "__main__":
    cli=argparse.ArgumentParser(description=__doc__)
    cli.add_argument("binary",type=Path)
    cli.add_argument("--fixture",type=Path)
    args=cli.parse_args()
    binary=args.binary.resolve(strict=True)
    if args.fixture:
        run(binary,args.fixture.resolve())
    else:
        with tempfile.TemporaryDirectory() as tmp:
            run(binary,Path(tmp))
