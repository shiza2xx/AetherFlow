//! Shared static GLB/BLEND evidence steps. The existing standalone Workbench
//! keeps its worker contract; the Module adapter opts into a bounded child.
use super::{
    R, asset_shared_worker as worker,
    groups::{json_read, ok_version, write_json},
    local_blender_editor::{Executable, private_settings},
    polish::{polish_request, setup_polish},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const LIMITS: worker::Limits = worker::Limits {
    timeout: Duration::from_secs(300),
    working_set: 1536 * 1024 * 1024,
    output: 12 * 1024 * 1024,
};

pub(super) enum Step {
    GenerateBaseline,
    VerifyBaseline,
    AuditPositions,
    VerifyReturn,
    GenerateStaticJoin,
    VerifyStaticJoin,
    GenerateRiggedJoin,
    VerifyRiggedJoin,
    GeneratePartTransform,
    VerifyPartTransform,
}

impl Step {
    fn protocol(&self) -> (&'static str, &'static str) {
        match self {
            Self::GenerateBaseline => ("asset_working_copy.py", "generate-asset-blend"),
            Self::VerifyBaseline => ("asset_working_copy.py", "verify-asset-blend"),
            Self::AuditPositions => ("asset_copy_geometry_audit.py", "audit-mesh-positions"),
            Self::VerifyReturn => ("asset_copy_geometry_audit.py", "verify-geometry-return"),
            Self::GenerateStaticJoin => ("asset_static_join.py", "generate-static-join"),
            Self::VerifyStaticJoin => ("asset_static_join.py", "verify-static-join"),
            Self::GenerateRiggedJoin => ("asset_rig_join.py", "generate-rigged-join"),
            Self::VerifyRiggedJoin => ("asset_rig_join.py", "verify-rigged-join"),
            Self::GeneratePartTransform => ("character_part_transform.py", "generate-part-transform"),
            Self::VerifyPartTransform => ("character_part_transform.py", "verify-part-transform"),
        }
    }
}

pub(super) enum Runner {
    Existing,
    Isolated {
        executable: Executable,
        since: Instant,
    },
}

impl Runner {
    pub(super) fn prepare(work: &Path, isolated: bool) -> R<Self> {
        if !isolated {
            setup_polish(work)?;
            return Ok(Self::Existing);
        }
        let since = Instant::now();
        let executable = Executable::resolve(work)?;
        private_settings(work)?;
        fs::create_dir(work.join("outputs"))
            .map_err(|_| "Cannot stage the Blender output folder.")?;
        let raw = worker::run(
            executable.command(work, work).arg("--version"),
            worker::Limits {
                timeout: Duration::from_secs(15),
                ..LIMITS
            },
        )?;
        if !String::from_utf8_lossy(&raw)
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("Blender "))
            .and_then(|version| version.split_whitespace().next())
            .is_some_and(ok_version)
        {
            return Err("The Module Workbench requires local Blender 5.3.".into());
        }
        executable.recheck()?;
        Ok(Self::Isolated { executable, since })
    }

    pub(super) fn step(&self, work: &Path, step: Step, config: &Value) -> R<Value> {
        let (script, mode) = step.protocol();
        let Self::Isolated { executable, since } = self else {
            return polish_request(work, script, mode, config);
        };
        let remaining = LIMITS.timeout.saturating_sub(since.elapsed());
        if remaining.is_zero() {
            return Err("The Module Workbench exhausted its Blender time budget.".into());
        }
        let request = work.join(format!("{mode}.json"));
        let report = work.join(format!("{mode}-report.json"));
        let mut wire = config.clone();
        wire["mode"] = json!(mode);
        wire["report"] = json!(report);
        write_json(&request, &wire)
            .map_err(|_| "Cannot stage the Module Workbench audit request.")?;
        let request_name = request.file_name().ok_or("Missing audit request.")?;
        executable.recheck()?;
        let mut command = executable.command(work, work);
        command
            .args([
                "--background",
                "--factory-startup",
                "--disable-autoexec",
                "--threads",
                "1",
                "--python-exit-code",
                "2",
                "--python",
                script,
                "--",
            ])
            .arg(request_name);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let status = worker::run(
            &mut command,
            worker::Limits {
                timeout: remaining,
                ..LIMITS
            },
        );
        let proof = json_read(&report, 2 * 1024 * 1024);
        if let Ok(value) = &proof
            && let Some(message) = value["error"].as_str()
        {
            #[cfg(test)]
            if std::env::var_os("AETHERFLOW_QA_PART_TRANSFORM").is_some()
                && matches!(step,Step::GeneratePartTransform|Step::VerifyPartTransform) {
                eprintln!("QA synthetic part transform step {mode}: {}",message.chars().take(500).collect::<String>());
            }
            // Only our structured diagnostics can reach the UI; a raw Blender
            // error can contain an external pathname or untrusted object data.
            return Err(
                if matches!(step, Step::GeneratePartTransform | Step::VerifyPartTransform) {
                    "Blender could not verify the requested mesh transform or preserved editable data."
                } else if matches!(step, Step::GenerateRiggedJoin | Step::VerifyRiggedJoin) {
                    "Blender could not verify the exact rigged join, its weighted corners or preserved rig/action data."
                } else if matches!(step, Step::GenerateStaticJoin | Step::VerifyStaticJoin) {
                    "Blender could not verify a static join with the selected objects and preserved material, UV, normal and geometry data."
                } else if message == "No vertex positions changed on the selected object." {
                    "No vertex positions changed on the selected object."
                } else if message.starts_with("Geometry audit rejected changes") {
                    "The edit changed protected geometry, UVs, materials or another object."
                } else {
                    "Blender could not verify the exact Module baseline or position-only edit."
                }
                .into(),
            );
        }
        status?;
        let proof = proof.map_err(|_| "Missing bounded Module Workbench verification.")?;
        if proof["format"] != 1
            || proof["mode"] != mode
            || proof["autoexec"] != "disabled"
            || proof["sourceHash"] != config["inputHash"]
            || !proof["blenderVersion"]
                .as_str()
                .and_then(|version| version.split_whitespace().next())
                .is_some_and(ok_version)
        {
            return Err("The Blender proof does not match the exact Module source.".into());
        }
        Ok(proof)
    }
}
