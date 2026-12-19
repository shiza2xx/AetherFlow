//! Private Blender runner for audited shared GLB operations. Rust supplies
//! every flag, isolated input and report limit. Only explicit output modes
//! write files to scratch, never to the project.
use super::{asset_shared_worker as worker, groups::ok_version, *};
use serde_json::{Value, json};
use std::{
    process::Command,
    time::{Duration, Instant},
};

const SURFACE: &str =
    include_str!("../../../app/docs/skills/aetherflow-asset-pipeline/scripts/asset_surface.py");
const SAFE_IMPORT: &str =
    include_str!("../../../app/docs/skills/aetherflow-asset-pipeline/scripts/asset_safe_import.py");
const MESH_HELPERS: &str = include_str!(
    "../../../app/docs/skills/aetherflow-asset-pipeline/scripts/asset_mesh_helpers.py"
);
const PREVIEW: &str =
    include_str!("../../../app/docs/skills/aetherflow-asset-pipeline/scripts/asset_preview.py");
const PREVIEW_SUPPORT: &str = include_str!(
    "../../../app/docs/skills/aetherflow-asset-pipeline/scripts/asset_preview_support.py"
);
const LIMITS: worker::Limits = worker::Limits {
    timeout: Duration::from_secs(300),
    working_set: 1536 * 1024 * 1024,
    output: 12 * 1024 * 1024,
};
const MAX_REPORT: u64 = 1024 * 1024;
pub(super) const MAX_MESHES: u64 = 8192;
pub(super) const MAX_FACES: u64 = 750_000;
pub(crate) const MAX_INVENTORY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SharedModelAudit {
    report_sha256: String,
    mesh_count: u64,
    face_count: u64,
    geometry_fingerprint: String,
}

impl SharedModelAudit {
    pub(crate) fn valid(&self) -> bool {
        valid_digest(&self.report_sha256)
            && (1..=MAX_MESHES).contains(&self.mesh_count)
            && (self.mesh_count..=MAX_FACES).contains(&self.face_count)
            && valid_digest(&self.geometry_fingerprint)
    }

    pub(crate) fn source_counts(&self) -> (u64, u64) {
        (self.mesh_count, self.face_count)
    }
}

fn checked_report(bytes: &[u8], expected_sha: &str, report_sha: String) -> R<SharedModelAudit> {
    let report: Value =
        serde_json::from_slice(bytes).map_err(|_| "Invalid shared verification report.")?;
    if report["schemaVersion"] != 1
        || report["mode"] != "verify"
        || report["ok"] != true
        || report["autoexec"] != "disabled"
        || report["sourceHash"] != expected_sha
        || report["outputs"].as_array().is_none_or(|v| !v.is_empty())
    {
        return Err("The Blender report did not verify this exact shared GLB.".into());
    }
    let result = SharedModelAudit {
        report_sha256: report_sha,
        mesh_count: report["meshCount"].as_u64().unwrap_or(0),
        face_count: report["faceCount"].as_u64().unwrap_or(0),
        geometry_fingerprint: report["geometryFingerprint"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    };
    if !result.valid() {
        return Err(
            "The verified shared model has missing or out-of-bound surface evidence.".into(),
        );
    }
    Ok(result)
}

fn blender(work: &Path) -> R<Command> {
    let exe = match std::env::var_os("AETHERFLOW_BLENDER") {
        Some(exe) if Path::new(&exe).is_absolute() => exe,
        Some(_) => return Err("AETHERFLOW_BLENDER must be the full path to Blender 5.3.".into()),
        None => "blender".into(),
    };
    let mut command = Command::new(exe);
    command
        .current_dir(work)
        .env("TEMP", work)
        .env("TMP", work)
        .env("TMPDIR", work)
        .env_remove("PYTHONPATH")
        .env_remove("PYTHONHOME");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    Ok(command)
}

pub(super) fn stage_surface_scripts(work: &Path) -> R<()> {
    for (name, script) in [
        ("asset_surface.py", SURFACE),
        ("asset_safe_import.py", SAFE_IMPORT),
        ("asset_mesh_helpers.py", MESH_HELPERS),
    ] {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(work.join(name))
            .and_then(|mut f| f.write_all(script.as_bytes()))
            .map_err(|_| "Cannot stage the trusted Blender surface scripts.")?;
    }
    Ok(())
}

pub(super) fn run_surface_script(work: &Path, version_error: &str) -> R<()> {
    run_surface_script_with_limit(work, version_error, LIMITS.timeout)
}

pub(super) fn run_surface_script_with_limit(
    work: &Path,
    version_error: &str,
    remaining: Duration,
) -> R<()> {
    let timeout = remaining.min(LIMITS.timeout);
    if timeout.is_zero() {
        return Err("The Blender operation exhausted its time budget.".into());
    }
    let started = Instant::now();
    let version = worker::run(
        blender(work)?.arg("--version"),
        worker::Limits {
            timeout: Duration::from_secs(15).min(timeout),
            ..LIMITS
        },
    )?;
    if !String::from_utf8_lossy(&version)
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("Blender "))
        .and_then(|v| v.split_whitespace().next())
        .is_some_and(ok_version)
    {
        return Err(version_error.into());
    }
    let args = [
        "--background",
        "--factory-startup",
        "--disable-autoexec",
        "--threads",
        "1",
        "--python-exit-code",
        "2",
        "--python",
        "asset_surface.py",
        "--",
        "request.json",
    ];
    let timeout = timeout.saturating_sub(started.elapsed());
    if timeout.is_zero() {
        return Err("The Blender operation exhausted its time budget.".into());
    }
    worker::run(
        blender(work)?.args(args),
        worker::Limits { timeout, ..LIMITS },
    )?;
    Ok(())
}

pub(super) fn read_worker_report(work: &Path, report_limit: u64) -> R<WorkerReport> {
    let report = crate::projects::open_regular_member(work, Path::new("report.json"))
        .map_err(|_| "Blender did not save a safe verification report.")?;
    let len = report
        .metadata()
        .map_err(|_| "Cannot inspect the Blender verification report.")?
        .len();
    if !(1..=report_limit).contains(&len) {
        return Err("The Blender verification report exceeds its byte limit.".into());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    let (_, sha256) = crate::projects::stream(report, &mut bytes, len)
        .map_err(|_| "The Blender verification report changed while reading.")?;
    Ok(WorkerReport { bytes, sha256 })
}

pub(crate) fn verify_shared_model(input: File, size: u64, sha: &str) -> R<SharedModelAudit> {
    let report = run_checked_source(input, size, sha, SurfaceMode::Verify)?;
    checked_report(&report.bytes, sha, report.sha256)
}

pub(super) enum SurfaceMode {
    Verify,
    Inventory,
}

enum WorkerMode<'a> {
    Audit(SurfaceMode),
    Inspect(&'a [String]),
    Guide,
    Partition(&'a super::asset_shared_partition::PartitionPlan),
    Material(MaterialBaseline<'a>),
}

pub(crate) struct MaterialBaseline<'a> {
    pub file: File,
    pub size: u64,
    pub sha256: &'a str,
}

pub(super) struct WorkerReport {
    pub(super) bytes: Vec<u8>,
    pub(super) sha256: String,
}

pub(super) fn run_checked_source(
    input: File,
    size: u64,
    sha: &str,
    mode: SurfaceMode,
) -> R<WorkerReport> {
    run_worker(input, size, sha, WorkerMode::Audit(mode), |report, _| {
        Ok(report)
    })
}

pub(super) fn render_checked_source<T>(
    input: File,
    size: u64,
    sha: &str,
    ids: &[String],
    read: impl FnOnce(WorkerReport, &Path) -> R<T>,
) -> R<T> {
    run_worker(input, size, sha, WorkerMode::Inspect(ids), read)
}

pub(super) fn guide_checked_source<T>(
    input: File,
    size: u64,
    sha: &str,
    read: impl FnOnce(WorkerReport, &Path) -> R<T>,
) -> R<T> {
    run_worker(input, size, sha, WorkerMode::Guide, read)
}

pub(super) fn partition_checked_source<T>(
    input: File,
    size: u64,
    sha: &str,
    plan: &super::asset_shared_partition::PartitionPlan,
    read: impl FnOnce(WorkerReport, &Path) -> R<T>,
) -> R<T> {
    run_worker(input, size, sha, WorkerMode::Partition(plan), read)
}

pub(super) fn material_checked_source<T>(
    input: File,
    size: u64,
    sha: &str,
    baseline: MaterialBaseline<'_>,
    read: impl FnOnce(WorkerReport, &Path) -> R<T>,
) -> R<T> {
    run_worker(input, size, sha, WorkerMode::Material(baseline), read)
}

fn run_worker<T>(
    input: File,
    size: u64,
    sha: &str,
    mode: WorkerMode<'_>,
    read: impl FnOnce(WorkerReport, &Path) -> R<T>,
) -> R<T> {
    let (mode_name, scratch_prefix, report_limit) = match &mode {
        WorkerMode::Audit(SurfaceMode::Verify) => {
            ("verify", "aetherflow-shared-verify-", MAX_REPORT)
        }
        WorkerMode::Audit(SurfaceMode::Inventory) => (
            "inventory",
            "aetherflow-shared-inventory-",
            MAX_INVENTORY_BYTES,
        ),
        WorkerMode::Inspect(ids) if super::asset_shared_inspection::inspection_ids_valid(ids) => {
            ("inspect", "aetherflow-shared-inspect-", MAX_INVENTORY_BYTES)
        }
        WorkerMode::Inspect(_) => {
            return Err("Choose one to eight exact inventory components.".into());
        }
        WorkerMode::Guide => ("guide", "aetherflow-shared-guide-", MAX_REPORT),
        WorkerMode::Partition(_) => (
            "partition",
            "aetherflow-shared-partition-",
            MAX_INVENTORY_BYTES,
        ),
        WorkerMode::Material(baseline)
            if (1..=512 * 1024 * 1024).contains(&baseline.size)
                && valid_digest(baseline.sha256) =>
        {
            ("verify-preview", "aetherflow-shared-material-", MAX_REPORT)
        }
        WorkerMode::Material(_) => {
            return Err("Invalid accepted FBX baseline size or digest.".into());
        }
    };
    if !(1..=glb::MAX_FILE).contains(&size) || !valid_digest(sha) {
        return Err("Invalid registered shared GLB size or digest.".into());
    }
    let scratch = tempfile::Builder::new()
        .prefix(scratch_prefix)
        .tempdir()
        .map_err(|_| "Cannot allocate a private Blender verification directory.")?;
    let work = scratch
        .path()
        .canonicalize()
        .map_err(|_| "Cannot inspect verification storage.")?;
    let input_root = work.join("input");
    let outputs = work.join("outputs");
    let source = input_root.join("source.glb");
    let report_path = work.join("report.json");
    let create = |path: &Path| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| "Cannot create a private verification file.")
    };
    fs::create_dir(&input_root)
        .and_then(|_| fs::create_dir(&outputs))
        .map_err(|_| "Cannot prepare private Blender verification storage.")?;
    if crate::projects::stream(input, create(&source)?, size)
        .map_err(|_| "The registered shared GLB failed verification.")?
        .1
        != sha
    {
        return Err("The registered shared GLB failed verification.".into());
    }
    stage_surface_scripts(&work)?;
    let mut config = json!({
        "mode":mode_name,"source":source,"sourceHash":sha,"report":report_path,
        "sourceManifest":{"inputRoot":input_root,"scratchRoot":work,"sourceHash":sha,"dependencies":[]},
        "outputDirectory":outputs,
    });
    let baseline_dir = "baseline";
    let baseline_file = "baseline/accepted.fbx";
    match &mode {
        WorkerMode::Inspect(ids) => config["componentIds"] = json!(ids),
        WorkerMode::Partition(plan) => config["assignments"] = plan.blender_assignments(),
        WorkerMode::Material(baseline) => {
            fs::create_dir(work.join(baseline_dir))
                .map_err(|_| "Cannot prepare a private accepted FBX baseline.")?;
            let fbx = create(&work.join(baseline_file))?;
            let source_file = baseline
                .file
                .try_clone()
                .map_err(|_| "Cannot read the accepted FBX baseline.")?;
            if crate::projects::stream(source_file, fbx, baseline.size)
                .map_err(|_| "The accepted FBX baseline failed verification.")?
                .1
                != baseline.sha256
            {
                return Err("The accepted FBX baseline failed verification.".into());
            }
            for (name, script) in [
                ("asset_preview.py", PREVIEW),
                ("asset_preview_support.py", PREVIEW_SUPPORT),
            ] {
                create(&work.join(name))?
                    .write_all(script.as_bytes())
                    .map_err(|_| "Cannot stage the trusted material preview verifier.")?;
            }
            // build_preview uses this known dependency list directly, while the
            // guarded importer expects distinct manifests for the two inputs.
            config["inputRoot"] = json!(input_root);
            config["scratchRoot"] = json!(work);
            config["dependencies"] = json!([]);
            config["foliageMask"] = json!(false);
            config["baseline"] = json!(work.join(baseline_file));
            config["baselineHash"] = json!(baseline.sha256);
            config["baselineManifest"] = json!({"inputRoot":work.join(baseline_dir),
                "scratchRoot":work,"sourceHash":baseline.sha256,"dependencies":[]});
        }
        WorkerMode::Audit(_) | WorkerMode::Guide => {}
    }
    serde_json::to_writer(create(&work.join("request.json"))?, &config)
        .map_err(|_| "Cannot stage the shared model verification request.")?;

    run_surface_script(&work, "Shared source verification requires Blender 5.3.")?;
    if matches!(mode, WorkerMode::Audit(_))
        && fs::read_dir(&outputs)
            .map_err(|_| "Cannot inspect Blender verification outputs.")?
            .next()
            .is_some()
    {
        return Err("Shared model verification unexpectedly produced a file.".into());
    }
    let unchanged = crate::projects::open_regular_member(&work, Path::new("input/source.glb"))
        .and_then(|f| crate::projects::stream(f, io::sink(), size))
        .is_ok_and(|(_, digest)| digest == sha);
    if !unchanged {
        return Err("The working shared GLB changed during verification.".into());
    }
    if let WorkerMode::Material(baseline) = &mode {
        let unchanged = crate::projects::open_regular_member(&work, Path::new(baseline_file))
            .and_then(|f| crate::projects::stream(f, io::sink(), baseline.size))
            .is_ok_and(|(_, digest)| digest == baseline.sha256);
        if !unchanged {
            return Err("The working FBX baseline changed during verification.".into());
        }
    }
    read(read_worker_report(&work, report_limit)?, &outputs)
}

#[cfg(test)]
#[test]
fn shared_worker_report_is_exact_bounded_and_has_no_outputs() {
    let source = "a".repeat(64);
    let receipt = "b".repeat(64);
    let good = json!({"schemaVersion":1,"mode":"verify","ok":true,"autoexec":"disabled",
        "sourceHash":source,"outputs":[],"meshCount":2,"faceCount":35,"geometryFingerprint":"c".repeat(64)});
    let verify =
        |raw: &Value| checked_report(&serde_json::to_vec(raw).unwrap(), &source, receipt.clone());
    assert!(verify(&good).is_ok());
    for (key, bad) in [
        ("schemaVersion", json!(2)),
        ("mode", json!("verify-preview")),
        ("ok", json!(false)),
        ("autoexec", json!("enabled")),
        ("sourceHash", json!("c".repeat(64))),
        ("outputs", json!([{"path":"preview.glb"}])),
        ("meshCount", json!(0)),
        ("meshCount", json!(MAX_MESHES + 1)),
        ("faceCount", json!(1)),
        ("faceCount", json!(MAX_FACES + 1)),
        ("faceCount", json!(3.5)),
        ("geometryFingerprint", json!("not a digest")),
    ] {
        let mut bad_report = good.clone();
        bad_report[key] = bad;
        assert!(verify(&bad_report).is_err(), "{key}");
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
#[ignore = "requires the local Blender 5.3 CLI"]
fn scoped_shared_submit_worker_repeated_direct_blender_version() {
    let work = tempfile::tempdir().unwrap();
    for i in 0..36 {
        let bytes = worker::run(
            blender(work.path()).unwrap().arg("--version"),
            worker::Limits {
                timeout: Duration::from_secs(15),
                ..LIMITS
            },
        )
        .unwrap_or_else(|e| panic!("direct Blender version launch {i}: {e}"));
        assert!(bytes.starts_with(b"Blender 5.3."), "launch {i}");
    }
}
