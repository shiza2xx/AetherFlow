//! Candidate-only restoration and independent Blender reopen.
use super::*;

const SCRIPT: &str = "stage14_surface_restore.py";
const RESTORE: &str = "native-character-uv-surface-restore";
const MAX_BLEND: u64 = 512 * 1024 * 1024;
const MAX_NORMAL_ERROR: f64 = 0.00002;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct SurfaceRestoreRequest {
    pub project_id: String,
    pub character_id: String,
    pub expected_revision: u64,
    pub expected_blend_sha256: String,
    pub snapshot_id: String,
}

impl SurfaceRestoreRequest {
    fn source_request(&self) -> SurfaceRequest {
        SurfaceRequest {
            project_id: self.project_id.clone(),
            character_id: self.character_id.clone(),
            expected_revision: self.expected_revision,
            expected_blend_sha256: self.expected_blend_sha256.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Detail {
    object: String,
    corners: usize,
    uv_layers: usize,
    material_slots: usize,
    max_normal_error: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RestoreProof {
    format: u8,
    profile: String,
    mode: String,
    input_hash: String,
    snapshot_hash: String,
    output_hash: String,
    protected_state_unchanged: bool,
    details: Vec<Detail>,
    autoexec: String,
}

impl RestoreProof {
    fn check(&self, mode: &str, input_hash: &str, snapshot_hash: &str) -> R<()> {
        if self.format != 1
            || self.profile != RESTORE
            || self.mode != mode
            || self.input_hash != input_hash
            || self.snapshot_hash != snapshot_hash
            || self.autoexec != "disabled-by-runner"
            || !valid_digest(&self.output_hash)
            || self.output_hash == self.input_hash
            || self.protected_state_unchanged != (mode == "audit")
            || (mode == "apply" && !self.details.is_empty())
        {
            return Err("The restore receipt did not match the exact input and candidate.".into());
        }
        Ok(())
    }

    fn verify_details(&self, snapshot: &[u8]) -> R<()> {
        let surface: Surface = serde_json::from_slice(snapshot).map_err(err)?;
        if self.details.len() != surface.meshes.len()
            || self
                .details
                .iter()
                .map(|d| &d.object)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != self.details.len()
            || self.details.iter().any(|d| {
                !d.max_normal_error.is_finite()
                    || !(0. ..=MAX_NORMAL_ERROR).contains(&d.max_normal_error)
                    || surface.meshes.get(&d.object).is_none_or(|m| {
                        m.corners != d.corners
                            || m.uv_layers.len() != d.uv_layers
                            || m.material_slots.len() != d.material_slots
                    })
            })
        {
            return Err("The reopened candidate did not prove the restored surfaces.".into());
        }
        Ok(())
    }
}

fn run(
    work: &Path,
    mode: &str,
    input: &Path,
    input_hash: &str,
    snapshot: &Path,
    snapshot_hash: &str,
    output: &Path,
    expected_output: Option<&str>,
) -> R<RestoreProof> {
    let request = format!("{mode}-request.json");
    let report = work.join(format!("{mode}-proof.json"));
    let mut args = json!({
        "mode":mode,"input":input,"inputHash":input_hash,"snapshot":snapshot,
        "snapshotHash":snapshot_hash,"output":output,"report":report,
    });
    if let Some(hash) = expected_output {
        args["outputHash"] = json!(hash);
    }
    write_json(&work.join(&request), &args)?;
    let args = [
        "--background",
        "--factory-startup",
        "--disable-autoexec",
        "--threads",
        "1",
        "--python-exit-code",
        "2",
        "--python",
        SCRIPT,
        "--",
        &request,
    ]
    .map(std::ffi::OsStr::new);
    run_blender(
        work,
        &args,
        &format!("{mode}.log"),
        Duration::from_secs(180),
    )?;
    let proof: RestoreProof =
        serde_json::from_value(json_read(&report, 128 * 1024)?).map_err(err)?;
    proof.check(mode, input_hash, snapshot_hash)?;
    Ok(proof)
}

struct Candidate {
    _temp: tempfile::TempDir,
    blend: PathBuf,
    bytes: u64,
    proof: RestoreProof,
    route: Route,
    source: Artifact,
    pin: fs::Metadata,
    snapshot_receipt_sha: String,
}

fn prepare(root: &Path, req: &SurfaceRestoreRequest) -> R<Candidate> {
    if !valid_digest(&req.snapshot_id) {
        return Err("Choose an exact saved surface snapshot ID.".into());
    }
    let source_request = req.source_request();
    let (route, source) = source_request.checked(root)?;
    let name = format!("{PREFIX}{}", req.snapshot_id);
    let (saved, _, files) = check_package(root, &req.character_id, &name, &route)?;
    let [(receipt, receipt_sha), (snapshot_path, snapshot_sha)] = files;
    let (snapshot, reopened_sha) = read(root, &snapshot_path, MAX_SNAPSHOT)?;
    if reopened_sha != snapshot_sha || reopened_sha != saved.proof.output_hash {
        return Err("The approved surface snapshot changed during verification.".into());
    }
    let temp = tempfile::Builder::new()
        .prefix("af-restore-surface-")
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    let input = work.join("input.blend");
    let snap = work.join("snapshot.json");
    let output = work.join("candidate.blend");
    let staged = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&input)
        .map_err(err)?;
    let pin = source_request
        .scope(root)?
        .verify(&source, staged, "approved surface BLEND")?;
    fs::write(&snap, &snapshot).map_err(err)?;
    prepare_worker(&work)?;
    let apply = run(
        &work,
        "apply",
        &input,
        &source.sha256,
        &snap,
        &snapshot_sha,
        &output,
        None,
    )?;
    let (bytes, hash) = hash_blend(&output)?;
    if hash != apply.output_hash {
        return Err("The written candidate did not match the restore result.".into());
    }
    let proof = run(
        &work,
        "audit",
        &input,
        &source.sha256,
        &snap,
        &snapshot_sha,
        &output,
        Some(&hash),
    )?;
    proof.verify_details(&snapshot)?;
    if hash_blend(&output)? != (bytes, hash)
        || proof.output_hash != apply.output_hash
        || read(root, &receipt, 32 * 1024)?.1 != receipt_sha
    {
        return Err("The audited candidate or its saved snapshot changed.".into());
    }
    Ok(Candidate {
        _temp: temp,
        blend: output,
        bytes,
        proof,
        route,
        source,
        pin,
        snapshot_receipt_sha: receipt_sha,
    })
}

fn hash_blend(path: &Path) -> R<(u64, String)> {
    let file = marked(path)?;
    let n = file.metadata().map_err(err)?.len();
    if path.extension().and_then(|s| s.to_str()) != Some("blend") || !(1..=MAX_BLEND).contains(&n) {
        return Err("Expected one bounded candidate BLEND.".into());
    }
    projects::stream(file, io::sink(), n)
}

fn prepare_worker(work: &Path) -> R<()> {
    for (name, script) in [
        (SCRIPT, include_str!("../stage14_surface_restore.py")),
        (super::SCRIPT, include_str!("../stage14_surface_capture.py")),
        (MASK_HELPER, include_str!("../stage14_uv_mask.py")),
        (
            "scoped_texture_capture.py",
            include_str!("../scoped_texture_capture.py"),
        ),
        (
            "scoped_texture_policy.py",
            include_str!("../scoped_texture_policy.py"),
        ),
        (
            "workbench_audit.py",
            include_str!(
                "../../../../app/docs/skills/aetherflow-character-pipeline/scripts/workbench_audit.py"
            ),
        ),
        (
            "preservation_fingerprint.py",
            include_str!(
                "../../../../app/docs/skills/aetherflow-character-pipeline/scripts/preservation_fingerprint.py"
            ),
        ),
        (
            "validate_workflow.py",
            include_str!(
                "../../../../app/docs/skills/atelier-character-pipeline/scripts/validate_workflow.py"
            ),
        ),
    ] {
        fs::write(work.join(name), script).map_err(err)?;
    }
    Ok(())
}

const RESTORED_PREFIX: &str = "uv-restore-";
const BLEND: &str = "candidate.blend";
const LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CandidateRecord {
    format: u8,
    character_id: String,
    route_revision: u64,
    snapshot_id: String,
    candidate_bytes: u64,
    proof: RestoreProof,
}

fn request_id(card: &str, rev: u64, source: &str, snapshot: &str) -> R<String> {
    Ok(digest(
        &serde_json::to_vec(&(1, card, rev, source, snapshot)).map_err(err)?,
    ))
}

pub(crate) fn allowed_restore_payload(card: &str, leaf: &str, file: &str) -> bool {
    crate::characters::valid_id(card)
        && leaf.strip_prefix(RESTORED_PREFIX).is_some_and(valid_digest)
        && matches!(file, BLEND | RECEIPT)
}

fn list_records(root: &Path, card: &str) -> R<Vec<String>> {
    let relative = relative(card);
    let Some(meta) = projects::checked(root, &relative)? else {
        return Ok(vec![]);
    };
    if !meta.is_dir() {
        return Err("The exact Character workspace is not an ordinary directory.".into());
    }
    let mut list = Vec::new();
    for (i, entry) in fs::read_dir(root.join(relative)).map_err(err)?.enumerate() {
        if i >= 4096 {
            return Err("The character workspace has too many members to verify.".into());
        }
        let entry = entry.map_err(err)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(RESTORED_PREFIX) {
            continue;
        }
        if !allowed_restore_payload(card, name, RECEIPT) || list.len() >= LIMIT {
            return Err("Invalid or oversized UV restore candidate history.".into());
        }
        list.push(name.to_owned());
    }
    Ok(list)
}

fn check_record(
    root: &Path,
    card: &str,
    leaf: &str,
    route: &Route,
) -> R<(CandidateRecord, [(PathBuf, String); 2])> {
    if !allowed_restore_payload(card, leaf, RECEIPT) {
        return Err("Use an exact saved surface restore candidate.".into());
    }
    let folder = relative(card).join(leaf);
    let receipt_path = folder.join(RECEIPT);
    let (meta, receipt_sha) = read(root, &receipt_path, 128 * 1024)?;
    let row: CandidateRecord = serde_json::from_slice(&meta).map_err(err)?;
    if row.format != 1
        || row.character_id != card
        || row.route_revision > route.revision
        || !valid_digest(&row.snapshot_id)
        || !(1..=MAX_BLEND).contains(&row.candidate_bytes)
        || leaf.strip_prefix(RESTORED_PREFIX)
            != Some(
                request_id(
                    card,
                    row.route_revision,
                    &row.proof.input_hash,
                    &row.snapshot_id,
                )?
                .as_str(),
            )
        || !route
            .rig_artifacts()
            .chain(route.polish_artifacts())
            .any(|a| a.extension == "blend" && a.sha256 == row.proof.input_hash)
    {
        return Err("The surface restore candidate has the wrong owner or source lineage.".into());
    }
    let (snap, _, [_, (snapshot_path, hash)]) =
        check_package(root, card, &format!("{PREFIX}{}", row.snapshot_id), route)?;
    row.proof
        .check("audit", &row.proof.input_hash, &snap.proof.output_hash)?;
    let (bytes, snap_hash) = read(root, &snapshot_path, MAX_SNAPSHOT)?;
    if snap_hash != hash {
        return Err("The exact saved snapshot bytes changed.".into());
    }
    row.proof.verify_details(&bytes)?;
    let blend_path = folder.join(BLEND);
    let input = projects::open_regular_member(root, &blend_path)?;
    if input.metadata().map_err(err)?.len() != row.candidate_bytes
        || projects::stream(input, io::sink(), row.candidate_bytes)?.1 != row.proof.output_hash
    {
        return Err("The saved restore candidate failed its BLEND checksum.".into());
    }
    let output_hash = row.proof.output_hash.clone();
    Ok((
        row,
        [(receipt_path, receipt_sha), (blend_path, output_hash)],
    ))
}

pub(crate) fn backup_restores(root: &Path, card: &str, route: &Route) -> R<Vec<(PathBuf, String)>> {
    list_records(root, card)?
        .iter()
        .map(|name| check_record(root, card, name, route).map(|(_, rows)| rows))
        .collect::<R<Vec<_>>>()
        .map(|rows| rows.into_iter().flatten().collect())
}

pub(crate) fn restore_surface(root: &Path, req: &SurfaceRestoreRequest) -> R<serde_json::Value> {
    let request = req.source_request();
    let (current, _) = request.checked(root)?;
    if !valid_digest(&req.snapshot_id) {
        return Err("Choose an exact saved surface snapshot ID.".into());
    }
    let folder = root.join(relative(&req.character_id));
    let _worker = projects::lease(&folder, ".uv-surface-worker.lock")
        .map_err(|_| "A surface operation is already in progress for this character.")?;
    let id = request_id(
        &req.character_id,
        req.expected_revision,
        &req.expected_blend_sha256,
        &req.snapshot_id,
    )?;
    let leaf = format!("{RESTORED_PREFIX}{id}");
    let names = list_records(root, &req.character_id)?;
    let already = names.contains(&leaf);
    let (row, files) = if already {
        let _catalog = projects::lease(root, ".characters.lock")?;
        let _route = current.guard(&folder)?;
        let (_, active) = request.checked(root)?;
        request
            .scope(root)?
            .verify(&active, io::sink(), "approved surface BLEND")?;
        check_record(root, &req.character_id, &leaf, &current)?
    } else {
        if names.len() >= LIMIT {
            return Err(
                "This character already has the maximum number of saved restore candidates.".into(),
            );
        }
        let staged = prepare(root, req)?;
        let _catalog = projects::lease(root, ".characters.lock")?;
        let _route = staged.route.guard(&folder)?;
        let (live, active) = request.checked(root)?;
        if live != staged.route
            || active != staged.source
            || !crate::viewer_inspect::same_object(
                &staged.pin,
                &request
                    .scope(root)?
                    .verify(&active, io::sink(), "approved surface BLEND")?,
            )
        {
            return Err("The exact surface source changed before saving the candidate.".into());
        }
        let (_, _, [(_, receipt_sha), (_, snapshot_sha)]) = check_package(
            root,
            &req.character_id,
            &format!("{PREFIX}{}", req.snapshot_id),
            &live,
        )?;
        if receipt_sha != staged.snapshot_receipt_sha || snapshot_sha != staged.proof.snapshot_hash
        {
            return Err("The exact saved snapshot changed before publication.".into());
        }
        let row = CandidateRecord {
            format: 1,
            character_id: req.character_id.clone(),
            route_revision: req.expected_revision,
            snapshot_id: req.snapshot_id.clone(),
            candidate_bytes: staged.bytes,
            proof: staged.proof,
        };
        let artifact = Artifact {
            sha256: row.proof.output_hash.clone(),
            original: BLEND.into(),
            extension: "blend".into(),
            bytes: staged.bytes,
            triangles: None,
        };
        uv_mask::publish_surface_candidate(
            &folder,
            folder.join(&leaf),
            &staged.blend,
            &artifact,
            &serde_json::to_vec_pretty(&row).map_err(err)?,
        )?;
        check_record(root, &req.character_id, &leaf, &live)?
    };
    Ok(json!({
        "id":id,"snapshotId":req.snapshot_id,"projectId":req.project_id,
        "characterId":req.character_id,"revision":req.expected_revision,"alreadySaved":already,
        "candidateOnly":true,"modelChanged":false,"proof":row.proof,
        "files":files.iter().map(|(path,sha)|json!({
            "projectFile":path.to_string_lossy().replace('\\',"/"),"sha256":sha,
        })).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_restore_request_id_changes_with_card_snapshot_or_revision() {
        let source = "a".repeat(64);
        let snap = "b".repeat(64);
        let one = request_id("character-Fixt01", 14, &source, &snap).unwrap();
        assert_ne!(
            one,
            request_id("character-Fixt02", 14, &source, &snap).unwrap()
        );
        assert_ne!(
            one,
            request_id("character-Fixt01", 15, &source, &snap).unwrap()
        );
        assert_ne!(
            one,
            request_id("character-Fixt01", 14, &source, &"c".repeat(64)).unwrap()
        );
        assert!(allowed_restore_payload(
            "character-Fixt01",
            &format!("{RESTORED_PREFIX}{one}"),
            BLEND
        ));
        assert!(!allowed_restore_payload(
            "character-Fixt01",
            &format!("{RESTORED_PREFIX}{one}"),
            "model.blend"
        ));
    }

    #[test]
    #[ignore = "requires Blender 5.3 and real captured synthetic surface fixtures"]
    fn real_surface_restore_audits_changed_uv_and_normals_and_refuses_changed_geometry() {
        let fixtures = PathBuf::from(std::env::var_os("AETHERFLOW_QA_SURFACE_RESTORE").unwrap());
        let negative = PathBuf::from(std::env::var_os("AETHERFLOW_QA_SURFACE_NEGATIVE").unwrap());
        let captured = fixtures.join("capture.json");
        let target =
            PathBuf::from(std::env::var_os("AETHERFLOW_QA_SURFACE_RESTORE_TARGET").unwrap());
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().canonicalize().unwrap();
        let approved = fs::read(&target).unwrap();
        let snapshot = fs::read(&captured).unwrap();
        let input = work.join("input.blend");
        let snap = work.join("snapshot.json");
        let output = work.join("candidate.blend");
        fs::write(&input, &approved).unwrap();
        fs::write(&snap, &snapshot).unwrap();
        prepare_worker(&work).unwrap();
        let source_sha = digest(&approved);
        let snap_sha = digest(&snapshot);
        let apply = run(
            &work,
            "apply",
            &input,
            &source_sha,
            &snap,
            &snap_sha,
            &output,
            None,
        )
        .unwrap();
        let (_, candidate_sha) = hash_blend(&output).unwrap();
        assert_eq!(apply.output_hash, candidate_sha);
        let audit = run(
            &work,
            "audit",
            &input,
            &source_sha,
            &snap,
            &snap_sha,
            &output,
            Some(&candidate_sha),
        )
        .unwrap();
        audit.verify_details(&snapshot).unwrap();
        assert_eq!(audit.details.len(), 2);
        assert!(
            audit
                .details
                .iter()
                .all(|d| d.max_normal_error <= MAX_NORMAL_ERROR)
        );
        assert_eq!(fs::read(&target).unwrap(), approved);

        let bad = tempfile::tempdir().unwrap();
        let work = bad.path().canonicalize().unwrap();
        let changed = fs::read(negative.join("changed-geometry.blend")).unwrap();
        let input = work.join("invalid.blend");
        let output = work.join("must-not-exist.blend");
        fs::write(&input, &changed).unwrap();
        prepare_worker(&work).unwrap();
        assert!(
            run(
                &work,
                "apply",
                &input,
                &digest(&changed),
                &snap,
                &snap_sha,
                &output,
                None
            )
            .is_err()
        );
        assert!(!output.exists());
        assert_eq!(fs::read(&input).unwrap(), changed);
    }

    #[test]
    #[ignore = "requires Blender 5.3 and a genuine Stage 14 portable fixture"]
    fn real_surface_restore_saves_separate_candidate_without_approving_and_keeps_cold_history() {
        let seed = PathBuf::from(std::env::var_os("AETHERFLOW_QA_SURFACE_PORTABLE").unwrap());
        let scratch = tempfile::tempdir().unwrap();
        let library = projects::Library::at(scratch.path().join("library"));
        let project = library.restore(&seed).unwrap();
        let root = &project.root;
        let catalog = crate::characters::Catalog::open(root).unwrap();
        let card = catalog.selected().unwrap();
        let dir = card.path(root);
        let route = Route::open(&dir).unwrap();
        let source = &route.returned_rig().unwrap().model;
        let capture_request = SurfaceRequest {
            project_id: project.info.id.clone(),
            character_id: card.id.clone(),
            expected_revision: route.revision,
            expected_blend_sha256: source.sha256.clone(),
        };
        let capture = save_surface(root, &capture_request).unwrap();
        let req = SurfaceRestoreRequest {
            project_id: capture_request.project_id,
            character_id: capture_request.character_id,
            expected_revision: capture_request.expected_revision,
            expected_blend_sha256: capture_request.expected_blend_sha256,
            snapshot_id: capture["id"].as_str().unwrap().into(),
        };
        let before = fs::read(dir.join(INDEX)).unwrap();
        let raw = fs::read(source.path(&dir)).unwrap();
        let mut stale = req.clone();
        stale.expected_revision -= 1;
        assert!(restore_surface(root, &stale).is_err());
        let mut wrong = req.clone();
        wrong.snapshot_id = "c".repeat(64);
        assert!(restore_surface(root, &wrong).is_err());
        assert!(backup_restores(root, &card.id, &route).unwrap().is_empty());
        let saved = restore_surface(root, &req).unwrap();
        assert_eq!(saved["candidateOnly"], true);
        assert_eq!(saved["modelChanged"], false);
        assert_eq!(saved["proof"]["protectedStateUnchanged"], true);
        let replay = restore_surface(root, &req).unwrap();
        assert_eq!(replay["id"], saved["id"]);
        assert_eq!(replay["alreadySaved"], true);
        let files = backup_restores(root, &card.id, &route).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(fs::read(dir.join(INDEX)).unwrap(), before);
        assert_eq!(fs::read(source.path(&dir)).unwrap(), raw);
        let archive =
            crate::characters::Catalog::lifecycle_preview(root, &project.info.id, &card.id, false)
                .unwrap();
        crate::characters::Catalog::apply_lifecycle(root, &project.info.id, &archive).unwrap();
        assert!(restore_surface(root, &req).is_err());
        let portable = library.backup(&project, None).unwrap();
        let reopened = library.restore(&portable).unwrap();
        assert_eq!(
            backup_restores(&reopened.root, &card.id, &route).unwrap(),
            files
        );
    }
}
