use super::*;
use foliage::ReviewRole::{Atlas, Cards};

fn review_rows(scope: &Scope, id: &str) -> Vec<J> {
    job_get(scope, id)["workflow"]["foliageCards"]
        .as_array()
        .unwrap()
        .clone()
}

fn record(scope: &Scope, job: &str, result: &J) -> J {
    review_rows(scope, job)
        .into_iter()
        .find(|r| r["operationId"] == result["operationId"])
        .unwrap()
}

fn current(scope: &Scope, job: &str) -> (jobs::Draft, foliage::Key) {
    let shown = live(scope, job);
    let key = foliage::views(&scope.root, &scope.id, &shown)
        .unwrap()
        .into_iter()
        .find_map(|v| v.current)
        .unwrap();
    (shown, key)
}

fn decide(scope: &Scope, job: &str, role: foliage::ReviewRole, decision: Decision) {
    let (shown, key) = current(scope, job);
    let mut prior = hashes(&scope.root);
    foliage::review(&scope.root, &scope.id, &shown, &key, role, decision).unwrap();
    let mut after = hashes(&scope.root);
    assert_ne!(
        prior.remove(Path::new(jobs::INDEX)),
        after.remove(Path::new(jobs::INDEX))
    );
    assert_eq!(prior, after, "only the human review index changes");
    assert_eq!(job_get(scope, job)["job"]["stage"], "geometry");
}

fn raw_receipt(scope: &Scope, result: &J) -> Vec<u8> {
    fs::read(scope.root.join(result["receiptPath"].as_str().unwrap())).unwrap()
}

fn readback(scope: &Scope, job: &str, item: Uuid, result: &J) -> J {
    let args = foliage_args(scope, job, item);
    if std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY").is_none() {
        return call(scope, SURFACE, args, None);
    }
    let response = rpc_with_worker(
        scope,
        "tools/call",
        json!({"name":SURFACE,"arguments":args}),
        Some(Path::new("/unused-foliage-replay-blender")),
    );
    assert_eq!(response["isError"], false, "{response}");
    let returned: J =
        serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(returned["data"]["operationId"], result["operationId"]);
    returned["data"].clone()
}

#[test]
#[ignore = "needs real Blender 5.3 only to build independent candidates; review and replay are local custody"]
fn native_foliage_human_roles_only_activate_one_same_pair_and_preserve_closed_history() {
    let t = tempfile::tempdir().unwrap();
    let (project, scope, draft, _) = job(t.path(), Mode::PropSet, true, false, false);
    let id = &draft.id;
    let item = foliage_item(&scope, id, "foliage");
    views_with_alpha(t.path(), &scope, id, 128);

    let a = call(&scope, SURFACE, foliage_args(&scope, id, item), None);
    let a_receipt = raw_receipt(&scope, &a);
    let (before, key_a) = current(&scope, id);
    let png = foliage::preview_atlas(&scope.root, &scope.id, &before, &key_a).unwrap();
    assert_eq!(png.dimensions(), (2048, 2048));
    decide(&scope, id, Atlas, Decision::Accept);
    let half = record(&scope, id, &a);
    assert_eq!(half["atlasStatus"], "accepted");
    assert_eq!(half["geometryStatus"], "pending");
    assert_eq!(half["active"], false);
    assert_eq!(half["reviewOpen"], true);
    assert_eq!(half["atlasReview"]["reviewedBy"], "human");
    assert!(half["atlasReview"]["reviewedAtUnixMs"].as_u64().unwrap() > 0);
    assert!(half.get("geometryReview").is_none());
    let hashes_after_atlas = hashes(&scope.root);
    assert!(
        foliage::review(
            &scope.root,
            &scope.id,
            &before,
            &key_a,
            Cards,
            Decision::Accept
        )
        .is_err()
    );
    assert_eq!(hashes(&scope.root), hashes_after_atlas);
    let replay = readback(&scope, id, item, &a);
    assert_eq!(replay["created"], false);
    assert_eq!(replay["operationId"], a["operationId"]);
    assert_eq!(replay["atlasStatus"], "accepted");
    assert_eq!(replay["geometryStatus"], "pending");
    assert_eq!(hashes(&scope.root), hashes_after_atlas);
    decide(&scope, id, Cards, Decision::Accept);
    let accepted_a = record(&scope, id, &a);
    assert_eq!(accepted_a["geometryStatus"], "accepted");
    assert_eq!(accepted_a["reviewOpen"], false);
    assert_eq!(accepted_a["active"], true);
    assert_eq!(accepted_a["atlasReview"], half["atlasReview"]);
    assert_eq!(raw_receipt(&scope, &a), a_receipt);

    let b = call(&scope, SURFACE, foliage_args(&scope, id, item), None);
    assert_eq!(b["created"], true);
    for key in [
        "operationId",
        "atlasCandidateId",
        "cardCandidateId",
        "directory",
    ] {
        assert_ne!(b[key], a[key]);
    }
    assert_eq!(b["dependencyFingerprint"], a["dependencyFingerprint"]);
    decide(&scope, id, Cards, Decision::Accept);
    let b_half = record(&scope, id, &b);
    assert_eq!(b_half["geometryStatus"], "accepted");
    assert_eq!(b_half["atlasStatus"], "pending");
    assert_eq!(record(&scope, id, &a), accepted_a);
    decide(&scope, id, Atlas, Decision::Reject);
    let b_closed = record(&scope, id, &b);
    assert_eq!(b_closed["atlasStatus"], "rejected");
    assert_eq!(b_closed["geometryReview"], b_half["geometryReview"]);
    assert_eq!(b_closed["reviewOpen"], false);
    assert_eq!(record(&scope, id, &a), accepted_a);

    let c = call(&scope, SURFACE, foliage_args(&scope, id, item), None);
    assert_ne!(c["operationId"], b["operationId"]);
    let (shown, k) = current(&scope, id);
    let package = scope.root.join(c["directory"].as_str().unwrap());
    let leaf = package.join(cards::MODELS[1]);
    let good = fs::read(&leaf).unwrap();
    let mut tamper = good.clone();
    tamper[17] ^= 1;
    fs::write(&leaf, tamper).unwrap();
    let bad = hashes(&scope.root);
    assert!(foliage::review(&scope.root, &scope.id, &shown, &k, Cards, Decision::Reject).is_err());
    assert_eq!(hashes(&scope.root), bad);
    fs::write(&leaf, good).unwrap();
    decide(&scope, id, Cards, Decision::Reject);
    let c_closed = record(&scope, id, &c);
    assert_eq!(c_closed["atlasStatus"], "pending");
    assert_eq!(c_closed["geometryStatus"], "rejected");
    assert!(c_closed.get("atlasReview").is_none());
    assert_eq!(c_closed["reviewOpen"], false);
    let new = live(&scope, id);
    let closed = foliage::views(&scope.root, &scope.id, &new)
        .unwrap()
        .pop()
        .unwrap()
        .closed
        .unwrap();
    let unchanged = hashes(&scope.root);
    assert!(
        foliage::review(
            &scope.root,
            &scope.id,
            &new,
            &closed,
            Atlas,
            Decision::Accept
        )
        .is_err()
    );
    assert_eq!(hashes(&scope.root), unchanged);

    let d = call(&scope, SURFACE, foliage_args(&scope, id, item), None);
    decide(&scope, id, Cards, Decision::Accept);
    assert_eq!(record(&scope, id, &d)["active"], false);
    assert_eq!(record(&scope, id, &a), accepted_a);
    decide(&scope, id, Atlas, Decision::Accept);
    let active_d = record(&scope, id, &d);
    assert_eq!(active_d["active"], true);
    assert_eq!(active_d["atlasStatus"], "accepted");
    assert_eq!(active_d["geometryStatus"], "accepted");
    let mut retired_a = accepted_a;
    retired_a["active"] = json!(false);
    assert_eq!(record(&scope, id, &a), retired_a);
    assert_eq!(record(&scope, id, &b), b_closed);
    assert_eq!(record(&scope, id, &c), c_closed);
    assert_eq!(raw_receipt(&scope, &a), a_receipt);
    let approvals = review_rows(&scope, id);
    assert_eq!(
        approvals.iter().filter(|row| row["active"] == true).count(),
        1
    );

    let destination = t.path().join("review-backup");
    fs::create_dir(&destination).unwrap();
    let archive = project.backup(&destination).unwrap();
    let restored = projects::Library::at(t.path().join("new-user-project"))
        .restore(&archive)
        .unwrap();
    let copied = Scope {
        root: restored.root.clone(),
        id: restored.info.id.clone(),
    };
    assert_ne!(copied.id, scope.id);
    assert_eq!(review_rows(&copied, id), approvals);
    assert_eq!(raw_receipt(&copied, &a), a_receipt);
    let reopened = live(&copied, id);
    let exact = foliage::views(&copied.root, &copied.id, &reopened)
        .unwrap()
        .pop()
        .unwrap()
        .accepted
        .unwrap();
    assert_eq!(
        exact.operation_id.to_string(),
        d["operationId"].as_str().unwrap()
    );
    let read_only = hashes(&copied.root);
    assert_eq!(
        foliage::preview_cards(&copied.root, &copied.id, &reopened, &exact)
            .unwrap()
            .1
            .triangles,
        12
    );
    assert!(
        foliage::review(
            &copied.root,
            &copied.id,
            &reopened,
            &exact,
            Atlas,
            Decision::Reject
        )
        .is_err()
    );
    assert_eq!(hashes(&copied.root), read_only);
}
