//! One master from an Asset Studio delivery, exported by the stock local
//! Blender surface recipe. Deliberately not the separate Assets-card FBX route.
use super::{
    asset_foliage::FoliageMedia,
    asset_scene::{FOLIAGE_POLICY, assembly_source_profile, verify_foliage_delivery_glb},
    asset_shared_inspection::same_output_name,
    asset_shared_partition::{exact_partition_files, fbx_container},
    asset_shared_verify::{
        read_worker_report, run_surface_script_with_limit, stage_surface_scripts,
    },
    *,
};
use crate::projects;
use serde_json::json;
use std::{io::Seek, time::Instant};

pub(crate) const MAX_DELIVERY_FBX: u64 = 512 * 1024 * 1024;
const VERIFY: &str = "Blender did not verify the exact native master export.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MasterExportFormat {
    Fbx,
    Glb,
}

impl MasterExportFormat {
    fn name(self) -> &'static str {
        match self {
            Self::Fbx => "model.fbx",
            Self::Glb => "model.glb",
        }
    }
}

pub(crate) struct DeliveryMasterFile {
    pub(crate) format: MasterExportFormat,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
    pub(crate) file: File,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Report {
    schema_version: u8,
    mode: String,
    ok: bool,
    autoexec: String,
    source_hash: String,
    outputs: Vec<Output>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    path: String,
    hash: String,
    format: MasterExportFormat,
}

fn create(path: &Path) -> R<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| "Cannot stage a private Blender delivery file.".into())
}

pub(crate) fn export_delivery_master<T>(
    src: File,
    size: u64,
    sha: &str,
    foliage: Option<FoliageMedia>,
    include_glb: bool,
    deadline: Instant,
    finish: impl FnOnce(&str, Vec<DeliveryMasterFile>) -> R<T>,
) -> R<T> {
    if !valid_digest(sha) || !(1..=glb::MAX_FILE).contains(&size) {
        return Err("Invalid sealed master size or digest for export.".into());
    }
    let scratch = tempfile::Builder::new()
        .prefix("aetherflow-asset-delivery-")
        .tempdir()
        .map_err(|_| "Cannot allocate private Blender delivery storage.")?;
    let work = scratch
        .path()
        .canonicalize()
        .map_err(|_| "Cannot inspect private delivery storage.")?;
    let input_dir = work.join("input");
    let output_dir = work.join("outputs");
    let source = input_dir.join("master.glb");
    fs::create_dir(&input_dir)
        .and_then(|()| fs::create_dir(&output_dir))
        .map_err(|_| "Cannot create private export input and output folders.")?;
    if projects::stream(src, create(&source)?, size)
        .map_err(|_| VERIFY)?
        .1
        != sha
    {
        return Err("The exact accepted master changed during delivery staging.".into());
    }
    let member = Path::new("input/master.glb");
    let count = assembly_source_profile(&work, member, size)?;
    stage_surface_scripts(&work)?;
    let formats = if include_glb {
        &[MasterExportFormat::Fbx, MasterExportFormat::Glb][..]
    } else {
        &[MasterExportFormat::Fbx][..]
    };
    let mut request = json!({
        "mode":"export","source":source,"sourceHash":sha,"formats":formats,"foliage":foliage.is_some(),
        "sourceManifest":{"inputRoot":input_dir,"scratchRoot":work,"sourceHash":sha,"dependencies":[]},
        "outputDirectory":output_dir, "report":work.join("report.json")
    });
    if foliage.is_some() {
        request["nativeFoliagePolicy"] = json!(FOLIAGE_POLICY);
    }
    serde_json::to_writer(create(&work.join("request.json"))?, &request)
        .map_err(|_| "Cannot encode the checked local Blender delivery request.")?;
    run_surface_script_with_limit(
        &work,
        "Asset Studio bundle export needs local Blender 5.3.",
        deadline.saturating_duration_since(Instant::now()),
    )?;
    let raw = read_worker_report(&work, 1024 * 1024)?;
    let report: Report = serde_json::from_slice(&raw.bytes).map_err(|_| VERIFY)?;
    if report.mode != "export"
        || report.schema_version != 1
        || !report.ok
        || report.autoexec != "disabled"
        || report.source_hash != sha
        || report.outputs.len() != formats.len()
        || projects::open_regular_member(&work, member)
            .and_then(|f| projects::stream(f, io::sink(), size))
            .map_err(|_| VERIFY)?
            .1
            != sha
    {
        return Err(VERIFY.into());
    }
    exact_partition_files(&output_dir, formats.iter().map(|f| f.name().into()))
        .map_err(|_| VERIFY)?;
    let mut files = Vec::new();
    for &format in formats {
        let name = format.name();
        let path = Path::new(name);
        let reported = report
            .outputs
            .iter()
            .find(|o| {
                o.format == format
                    && valid_digest(&o.hash)
                    && same_output_name(&output_dir.join(name), &o.path)
            })
            .ok_or(VERIFY)?;
        let mut file = projects::open_regular_member(&output_dir, path).map_err(|_| VERIFY)?;
        let bytes = file.metadata().map_err(|_| VERIFY)?.len();
        match format {
            MasterExportFormat::Fbx => {
                if !(64..=MAX_DELIVERY_FBX).contains(&bytes)
                    || !fbx_container(&mut file, bytes).map_err(|_| VERIFY)?
                {
                    return Err("An exported master is not a supported binary FBX.".into());
                }
                file.rewind().map_err(|_| VERIFY)?;
                if projects::stream(file, io::sink(), bytes)
                    .map_err(|_| VERIFY)?
                    .1
                    != reported.hash
                {
                    return Err(VERIFY.into());
                }
            }
            MasterExportFormat::Glb => {
                if assembly_source_profile(&output_dir, path, bytes).map_err(|_| VERIFY)? != count {
                    return Err("The exported GLB did not preserve the native master's mesh and triangle counts.".into());
                }
                let scene =
                    glb::load_sized_verified_stream(name.into(), file, bytes, &reported.hash)
                        .map_err(|_| VERIFY)?;
                if let Some(ref media) = foliage {
                    verify_foliage_delivery_glb(&scene, media)?;
                }
                drop(scene);
            }
        }
        // The caller streams and hashes the exact same declared bytes into
        // its owned bundle; no worker-chosen source or path escapes scratch.
        let file = projects::open_regular_member(&output_dir, path).map_err(|_| VERIFY)?;
        files.push(DeliveryMasterFile {
            format,
            bytes,
            sha256: reported.hash.clone(),
            file,
        });
    }
    finish(&raw.sha256, files)
}
