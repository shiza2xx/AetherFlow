// Transport-level tests through the actual scoped Project MCP encoder/decoder.
// Direct calls to the core publisher model approved/admitted work, not GPUI proof.
use super::*;
use crate::viewer_capture_request::{self as request, Binding, Claim, Offer};
use std::time::Instant;
use uuid::Uuid;

const LOCK: &str = ".viewer-capture-request.lock";
const ROW: &str = ".viewer-capture-request.json";

fn wire_request(project: &projects::Project, args: J) -> J {
    wire_named(project, PROTOCOLS[0], VIEWER_CAPTURE_REQUEST, args)
}

fn discovery(project: &projects::Project, card: &str) -> J {
    json!({"projectId":project.info.id,"characterId":card,"mode":"offer"})
}

fn action(offer: &Offer, id: Uuid, mode: &str) -> J {
    let binding = &offer.scope;
    json!({
        "projectId":binding.project_id,"characterId":binding.character_id,"mode":mode,
        "offerId":offer.id,"requestId":id,"slot":binding.slot,
        "expectedRevisionSha256":binding.revision_sha256,
    })
}

fn status(f: &Fixture, offer: &Offer, id: Uuid) -> J {
    text_only(&wire_request(&f.project, action(offer, id, "status")))
}

fn view() -> raster::View {
    raster::View {
        look: raster::Look::Material,
        yaw: 0.2,
        pitch: -0.3,
        zoom: 1.,
        pan: Vec2::ZERO,
        frame: Some((Vec3::ZERO, Vec3::ONE)),
    }
}

fn begin(f: &Fixture) -> (Offer, Uuid) {
    let offer = request::arm(&f.project.root, Binding::of(&f.source)).unwrap();
    let id = Uuid::new_v4();
    let queued = wire_request(&f.project, action(&offer, id, "submit"));
    assert_eq!(text_only(&queued)["status"], "queuedUnacknowledged");
    (offer, id)
}

fn prepared(f: &Fixture, claim: &Claim) -> viewer_capture::Prepared {
    f.source
        .clone()
        .seal()
        .unwrap()
        .prepare_reserved(&f.model, &BGRA, (2, 2), view(), claim.capture_id)
        .unwrap()
}

fn age(root: &Path) {
    let path = root.join(ROW);
    let mut row: J = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let old = request::now_ms() - 1_000;
    row["offer"]["issuedAtUnixMs"] = json!(old - 60_000);
    row["offer"]["expiresAtUnixMs"] = json!(old);
    fs::write(path, serde_json::to_vec(&row).unwrap()).unwrap();
}

#[test]
fn viewer_capture_request_is_closed_one_time_and_only_the_reserved_pair_acknowledges_it() {
    let f = fixture();
    let root = &f.project.root;
    let empty = tree(root);
    assert_eq!(
        text_only(&wire_request(
            &f.project,
            discovery(&f.project, &f.source.owner.card)
        )),
        json!({"status":"unavailable"})
    );
    assert_eq!(tree(root), empty, "discovery never creates a lock or row");

    let offer = request::arm(root, Binding::of(&f.source)).unwrap();
    let offered = text_only(&wire_request(
        &f.project,
        discovery(&f.project, &f.source.owner.card),
    ));
    assert_eq!(offered["offerId"], json!(offer.id));
    assert_eq!(offered["revisionSha256"], f.source.revision.id());
    assert_eq!(offered["slot"], "current");
    assert_eq!(offered["status"], "offered");
    assert!(!offered.to_string().contains(root.to_str().unwrap()));
    let wrong_card = text_only(&wire_request(&f.project, discovery(&f.project, &f.other)));
    assert_eq!(wrong_card, json!({"status":"unavailable"}));

    let id = Uuid::new_v4();
    let bogus = tree(root);
    let mut mixed = discovery(&f.project, &f.source.owner.card);
    mixed["requestId"] = json!(id);
    fail(&wire_request(&f.project, mixed));
    for (key, value) in [
        ("projectId", json!("project-0123456789AB")),
        ("mode", json!("approve")),
        ("offerId", json!(Uuid::nil())),
        ("requestId", json!("../frame.png")),
        ("slot", json!("latest")),
        ("expectedRevisionSha256", json!("A".repeat(64))),
        ("path", json!("/outside/frame.png")),
    ] {
        let mut args = action(&offer, id, "submit");
        args[key] = value;
        assert!(!fail(&wire_request(&f.project, args)).contains("/outside/"));
    }
    let mut decoy = action(&offer, id, "submit");
    decoy["characterId"] = json!(f.other);
    assert_eq!(
        text_only(&wire_request(&f.project, decoy)),
        json!({"status":"notFound"})
    );
    let mut wrong_slot = action(&offer, id, "submit");
    wrong_slot["slot"] = json!("candidate");
    assert_eq!(
        text_only(&wire_request(&f.project, wrong_slot)),
        json!({"status":"notFound"})
    );
    let mut wrong_revision = action(&offer, id, "submit");
    wrong_revision["expectedRevisionSha256"] = json!("0".repeat(64));
    assert_eq!(
        text_only(&wire_request(&f.project, wrong_revision)),
        json!({"status":"notFound"})
    );
    assert_eq!(status(&f, &offer, id), json!({"status":"notFound"}));
    assert_eq!(tree(root), bogus);

    let submit = action(&offer, id, "submit");
    let queued = text_only(&wire_request(&f.project, submit.clone()));
    assert_eq!(queued["status"], "queuedUnacknowledged");
    assert_eq!(queued["requestId"], json!(id));
    assert!(queued.get("captureId").is_none());
    let queued_tree = tree(root);
    fail(&wire_request(
        &f.project,
        action(&offer, Uuid::new_v4(), "submit"),
    ));
    assert_eq!(status(&f, &offer, id), queued);
    assert_eq!(text_only(&wire_request(&f.project, submit.clone())), queued);
    assert_eq!(tree(root), queued_tree);
    fail(&tool(&f.project, f.latest()));

    f.save(BGRA); // Equal encoded pixels, real ordinary saved package.
    let manual = text_only(&tool(&f.project, f.latest()));
    assert_eq!(status(&f, &offer, id), queued);
    let claim = request::claim(root, &offer, id).unwrap();
    assert!(request::claim(root, &offer, id).is_err());
    let prepared = prepared(&f, &claim);
    let proof = prepared.proof();
    assert_ne!(manual["captureId"], json!(proof.id));
    assert_eq!(manual["pngSha256"], proof.png_sha256);
    request::reserve(root, &claim, proof.clone()).unwrap();
    assert!(request::reserve(root, &claim, proof.clone()).is_err());
    let waiting = status(&f, &offer, id);
    assert_eq!(waiting["status"], "approvalRecorded");
    assert!(waiting.get("captureId").is_none());
    let staged_mailbox = fs::read(root.join(ROW)).unwrap();

    assert_eq!(
        request::publish(root, &claim, prepared, Instant::now() + request::TTL).unwrap(),
        (2, 2)
    );
    // A caller that missed all foreground/stdio acknowledgement still
    // recovers the exact pair. No second mutable ack or newest-file lookup.
    assert_eq!(fs::read(root.join(ROW)).unwrap(), staged_mailbox);
    let saved = status(&f, &offer, id);
    assert_eq!(saved["status"], "saved");
    assert_eq!(saved["captureId"], json!(proof.id));
    assert_eq!(saved["pngSha256"], proof.png_sha256);
    f.save(BGRA);
    let newest = text_only(&tool(&f.project, f.latest()));
    assert_ne!(newest["captureId"], saved["captureId"]);
    assert_eq!(text_only(&wire_request(&f.project, submit)), saved);
    age(root);
    assert_eq!(status(&f, &offer, id)["captureId"], saved["captureId"]);

    let backup = f.library.backup(&f.project, None).unwrap();
    let portable = f.library.restore(&backup).unwrap();
    let clone_pre = tree(&portable.root);
    let clone_card = &f.source.owner.card;
    assert!(!portable.root.join(ROW).exists() && !portable.root.join(LOCK).exists());
    let mut cloned_status = action(&offer, id, "status");
    cloned_status["projectId"] = json!(portable.info.id);
    assert_eq!(
        text_only(&wire_request(&portable, cloned_status)),
        json!({"status":"notFound"})
    );
    let mut exact_capture = json!({
        "projectId":portable.info.id,"characterId":clone_card,"mode":"read",
        "captureId":saved["captureId"],"expectedPngSha256":saved["pngSha256"],
    });
    let returned = tool(&portable, exact_capture.clone());
    assert_eq!(data(&returned)["origin"]["projectId"], f.project.info.id);
    assert_eq!(
        png(&returned),
        fs::read(f.files(&saved).join("frame.png")).unwrap()
    );
    assert_eq!(clone_pre, tree(&portable.root)); // restore and read only

    // Same semantically valid receipt and PNG, but not the exact precommit.
    // The historical read intentionally preserves its old contract.
    let receipt = f.files(&saved).join("capture.json");
    let mut bytes = fs::read(&receipt).unwrap();
    bytes.push(b'\n');
    fs::write(receipt, bytes).unwrap();
    let interrupted = status(&f, &offer, id);
    assert_eq!(interrupted["status"], "interrupted");
    assert!(interrupted.get("captureId").is_none());
    exact_capture["projectId"] = json!(f.project.info.id);
    assert_eq!(
        data(&tool(&f.project, exact_capture))["captureId"],
        saved["captureId"]
    );
}

#[test]
fn viewer_capture_request_decline_expiry_and_late_custody_never_write_a_new_package() {
    let f = fixture();
    let root = &f.project.root;
    let (offer, id) = begin(&f);
    assert_eq!(request::pending(root, &offer).unwrap(), Some(id));
    request::disarm(root, &offer, Some(id)).unwrap();
    assert!(request::pending(root, &offer).is_err());
    assert!(request::claim(root, &offer, id).is_err());
    assert_eq!(status(&f, &offer, id)["status"], "declined");
    fail(&tool(&f.project, f.latest()));

    let (offer, id) = begin(&f);
    age(root);
    let expired = status(&f, &offer, id);
    assert_eq!(expired["status"], "expired");
    assert!(expired.get("captureId").is_none());
    assert!(request::claim(root, &offer, id).is_err());

    // The final foreground deadline and the wall expiry are independent.
    let (offer, id) = begin(&f);
    let claim = request::claim(root, &offer, id).unwrap();
    let p = prepared(&f, &claim);
    request::reserve(root, &claim, p.proof()).unwrap();
    assert!(request::publish(root, &claim, p, Instant::now()).is_err());
    assert!(status(&f, &offer, id).get("captureId").is_none());
    fail(&tool(&f.project, f.latest()));
    age(root);
    assert_eq!(status(&f, &offer, id)["status"], "interrupted");

    // The private proof alone does not authorize saving the same pixels for
    // another owner, even if the same raw source and reserved UUID were used.
    let (offer, id) = begin(&f);
    let claim = request::claim(root, &offer, id).unwrap();
    let foreign = Source {
        owner: Owner {
            card: f.other.clone(),
            ..f.source.owner.clone()
        },
        ..f.source.clone()
    };
    let p = foreign
        .seal()
        .unwrap()
        .prepare_reserved(&f.model, &BGRA, (2, 2), view(), claim.capture_id)
        .unwrap();
    request::reserve(root, &claim, p.proof()).unwrap();
    assert!(request::publish(root, &claim, p, Instant::now() + request::TTL).is_err());
    assert!(status(&f, &offer, id).get("captureId").is_none());
    fail(&tool(&f.project, f.latest()));
    fail(&tool(&f.project, latest_args(&f.project, &f.other)));

    let (offer, id) = begin(&f);
    let claim = request::claim(root, &offer, id).unwrap();
    let p = prepared(&f, &claim);
    request::reserve(root, &claim, p.proof()).unwrap();
    // Replace the managed model with identical bytes but a different inode
    // after the real PNG/receipt have been encoded and reserved.
    let card = root.join("characters").join(&f.source.owner.card);
    let path = f.source.revision.path(&card);
    let original = fs::read(&path).unwrap();
    fs::rename(&path, path.with_extension("held")).unwrap();
    fs::write(&path, original).unwrap();
    let before = fs::read(root.join(ROW)).unwrap();
    assert!(request::publish(root, &claim, p, Instant::now() + request::TTL).is_err());
    assert_eq!(fs::read(root.join(ROW)).unwrap(), before);
    fail(&tool(&f.project, f.latest()));
    assert!(fs::read_dir(card).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".viewer-capture-stage-")
    }));
    age(root);
    assert_eq!(status(&f, &offer, id)["status"], "interrupted");
    let superseding = request::arm(root, Binding::of(&f.source)).unwrap();
    assert_ne!(superseding.id, offer.id);
    assert_eq!(status(&f, &offer, id), json!({"status":"notFound"}));
    let current = Uuid::new_v4();
    assert_eq!(
        text_only(&wire_request(
            &f.project,
            action(&superseding, current, "submit")
        ))["status"],
        "queuedUnacknowledged"
    );
    let before_stale_retire = tree(root);
    assert!(request::disarm(root, &offer, None).is_err());
    assert_eq!(tree(root), before_stale_retire);
    assert_eq!(
        status(&f, &superseding, current)["status"],
        "queuedUnacknowledged"
    );
    request::disarm(root, &superseding, None).unwrap();
    assert_eq!(status(&f, &superseding, current)["status"], "interrupted");
}

#[cfg(unix)]
#[test]
fn viewer_capture_request_uses_one_ordinary_bounded_mailbox_under_the_lease() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let f = fixture();
    let root = &f.project.root;
    let (offer, id) = begin(&f);
    assert_eq!(
        fs::metadata(root.join(LOCK)).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(root.join(ROW)).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join(LOCK))
        .unwrap();
    lock.try_lock().unwrap();
    let before = tree(root);
    let blocked = wire_request(&f.project, action(&offer, id, "status"));
    assert!(fail(&blocked).contains("busy"));
    assert!(request::claim(root, &offer, id).is_err());
    assert_eq!(tree(root), before);
    drop(lock);

    let outside = tempfile::NamedTempFile::new().unwrap();
    fs::write(outside.path(), b"leave this file alone").unwrap();
    let raw = fs::read(root.join(ROW)).unwrap();
    fs::remove_file(root.join(ROW)).unwrap();
    symlink(outside.path(), root.join(ROW)).unwrap();
    fail(&wire_request(&f.project, action(&offer, id, "status")));
    assert!(request::arm(root, Binding::of(&f.source)).is_err());
    assert_eq!(fs::read(outside.path()).unwrap(), b"leave this file alone");

    fs::remove_file(root.join(ROW)).unwrap();
    let sibling = root.join("unrelated-fixture");
    fs::write(&sibling, &raw).unwrap();
    fs::set_permissions(&sibling, fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&sibling, root.join(ROW)).unwrap();
    fail(&wire_request(&f.project, action(&offer, id, "status")));
    assert_eq!(fs::read(&sibling).unwrap(), raw);
    fs::remove_file(root.join(ROW)).unwrap();
    fs::rename(sibling, root.join(ROW)).unwrap();
    fs::write(root.join(ROW), vec![b' '; 8193]).unwrap();
    fail(&wire_request(&f.project, action(&offer, id, "status")));
    assert!(request::arm(root, Binding::of(&f.source)).is_err());
    fail(&tool(&f.project, f.latest()));
}
