//! Verify one owned material return and derive a preview from a private copy.
//! The Legacy comparator reports differences for human review, not permission
//! to change the accepted geometry or to claim material compatibility.
use super::{asset_shared_verify as blender, *};
use std::{collections::HashSet, sync::Arc};

const PREVIEW_FILE: &str = "preview.glb";
const LIMIT_ORIGINAL: u32 = 8192;
const LIMIT_PREVIEW: u32 = 1024;
const MAX_NAMES: usize = 8192;
const INVALID: &str = "Invalid material verification or preview evidence.";

fn label(name: &str) -> bool {
    !name.is_empty() && name.len() <= 512 && !name.chars().any(char::is_control)
}

fn distinct<'a>(list: impl IntoIterator<Item = &'a str>, max: usize) -> bool {
    let mut seen = HashSet::new();
    list.into_iter()
        .all(|name| label(name) && seen.len() < max && seen.insert(name))
}

fn dims(size: [u32; 2], side: u32) -> bool {
    size.into_iter().all(|v| (1..=side).contains(&v))
        && u64::from(size[0]) * u64::from(size[1]) <= 16 * 1024 * 1024
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImageProof {
    image: String,
    width: u32,
    height: u32,
    decoded_pixel_hash: String,
    decoded: bool,
}

impl ImageProof {
    fn valid(&self, side: u32) -> bool {
        label(&self.image)
            && dims([self.width, self.height], side)
            && valid_digest(&self.decoded_pixel_hash)
            && self.decoded
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Maps {
    base_color: Option<ImageProof>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MaterialBinding {
    material: String,
    maps: Maps,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UvLayers {
    object: String,
    layers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bindings {
    asset_source_materials: Vec<MaterialBinding>,
    uv: Vec<UvLayers>,
    asset_proxy_materials: Vec<MaterialBinding>,
    proxy_output_hash: String,
}

impl Bindings {
    fn valid(&self, meshes: u64, proxy_sha: &str) -> bool {
        let materials = |layers: &[MaterialBinding], side| {
            distinct(layers.iter().map(|m| m.material.as_str()), MAX_NAMES)
                && layers
                    .iter()
                    .all(|m| m.maps.base_color.as_ref().is_none_or(|i| i.valid(side)))
        };
        self.proxy_output_hash == proxy_sha
            && self.uv.len() as u64 == meshes
            && distinct(self.uv.iter().map(|u| u.object.as_str()), MAX_NAMES)
            && self
                .uv
                .iter()
                .all(|u| distinct(u.layers.iter().map(String::as_str), 64))
            && materials(&self.asset_source_materials, LIMIT_ORIGINAL)
            && materials(&self.asset_proxy_materials, LIMIT_PREVIEW)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TextureSize {
    name: String,
    original_size: [u32; 2],
    preview_size: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum MaterialWarning {
    MissingUvLayers,
    MissingMaterials,
    MissingTextureFiles,
    GeometryDiffers,
    UvLayoutDiffers,
    UvComparisonUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MaterialSummary {
    mesh_count: u64,
    face_count: u64,
    geometry_compatible: bool,
    uv_compatible: Option<bool>,
    warnings: Vec<MaterialWarning>,
}

impl MaterialSummary {
    pub(crate) fn faces(&self) -> u64 {
        self.face_count
    }

    pub(crate) fn review_warnings(&self) -> Vec<&'static str> {
        self.warnings
            .iter()
            .map(|flag| match flag {
                MaterialWarning::MissingUvLayers => {
                    "The returned model has meshes without UV layers."
                }
                MaterialWarning::MissingMaterials => "Some returned meshes have no material.",
                MaterialWarning::MissingTextureFiles => {
                    "The saved audit reported missing texture files."
                }
                MaterialWarning::GeometryDiffers => {
                    "Imported geometry differs from the accepted FBX."
                }
                MaterialWarning::UvLayoutDiffers => {
                    "Imported UV layout differs from the accepted FBX."
                }
                MaterialWarning::UvComparisonUnavailable => {
                    "The saved audit could not compare UV layouts."
                }
            })
            .collect()
    }

    pub(crate) fn valid(&self) -> bool {
        let flags: HashSet<_> = self.warnings.iter().copied().collect();
        let (mesh, faces) = (self.mesh_count, self.face_count);
        (1..=blender::MAX_MESHES).contains(&mesh)
            && (mesh..=blender::MAX_FACES).contains(&faces)
            && flags.len() == self.warnings.len()
            && flags.contains(&MaterialWarning::GeometryDiffers) == !self.geometry_compatible
            && flags.contains(&MaterialWarning::UvLayoutDiffers)
                == (self.uv_compatible == Some(false))
            && flags.contains(&MaterialWarning::UvComparisonUnavailable)
                == self.uv_compatible.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MaterialAudit {
    source_sha256: String,
    baseline_sha256: String,
    preview_sha256: String,
    report_sha256: String,
    mesh_count: u64,
    face_count: u64,
    geometry_fingerprint: String,
    uv_fingerprint: Option<String>,
    geometry_compatible: bool,
    uv_compatible: Option<bool>,
    uv_missing_meshes: Vec<String>,
    unassigned_material_meshes: Vec<String>,
    missing_textures: Vec<String>,
    textures: Vec<TextureSize>,
    binding_proof: Bindings,
}

impl MaterialAudit {
    pub(crate) fn valid(&self, source: &str, baseline: &str, preview: &str) -> bool {
        self.source_sha256 == source
            && self.baseline_sha256 == baseline
            && self.preview_sha256 == preview
            && [
                source,
                baseline,
                preview,
                &self.report_sha256,
                &self.geometry_fingerprint,
            ]
            .into_iter()
            .all(valid_digest)
            && (1..=blender::MAX_MESHES).contains(&self.mesh_count)
            && (self.mesh_count..=blender::MAX_FACES).contains(&self.face_count)
            && self.uv_fingerprint.as_deref().is_none_or(valid_digest)
            && self.uv_fingerprint.is_some() == self.uv_missing_meshes.is_empty()
            && distinct(
                self.uv_missing_meshes.iter().map(String::as_str),
                self.mesh_count as usize,
            )
            && distinct(
                self.unassigned_material_meshes.iter().map(String::as_str),
                self.mesh_count as usize,
            )
            && distinct(self.missing_textures.iter().map(String::as_str), MAX_NAMES)
            && self.uv_missing_meshes.iter().all(|name| {
                self.binding_proof
                    .uv
                    .iter()
                    .any(|u| &u.object == name && u.layers.is_empty())
            })
            && self
                .binding_proof
                .uv
                .iter()
                .filter(|u| u.layers.is_empty())
                .count()
                == self.uv_missing_meshes.len()
            && self
                .unassigned_material_meshes
                .iter()
                .all(|name| self.binding_proof.uv.iter().any(|u| &u.object == name))
            && distinct(self.textures.iter().map(|t| t.name.as_str()), MAX_NAMES)
            && self.textures.iter().all(|t| {
                dims(t.original_size, LIMIT_ORIGINAL)
                    && dims(t.preview_size, LIMIT_PREVIEW)
                    && t.preview_size
                        .into_iter()
                        .zip(t.original_size)
                        .all(|(a, b)| a <= b)
            })
            && self.binding_proof.valid(self.mesh_count, preview)
    }

    pub(crate) fn summary(&self) -> MaterialSummary {
        use MaterialWarning::*;
        let warnings = [
            (!self.uv_missing_meshes.is_empty(), MissingUvLayers),
            (
                !self.unassigned_material_meshes.is_empty(),
                MissingMaterials,
            ),
            (!self.missing_textures.is_empty(), MissingTextureFiles),
            (!self.geometry_compatible, GeometryDiffers),
            (self.uv_compatible == Some(false), UvLayoutDiffers),
            (self.uv_compatible.is_none(), UvComparisonUnavailable),
        ]
        .into_iter()
        .filter_map(|(on, warning)| on.then_some(warning))
        .collect();
        MaterialSummary {
            mesh_count: self.mesh_count,
            face_count: self.face_count,
            geometry_compatible: self.geometry_compatible,
            uv_compatible: self.uv_compatible,
            warnings,
        }
    }

    pub(crate) fn preview_sha256(&self) -> &str {
        &self.preview_sha256
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    schema_version: u8,
    mode: String,
    ok: bool,
    autoexec: String,
    source_hash: String,
    baseline_hash: String,
    mesh_count: u64,
    face_count: u64,
    geometry_fingerprint: String,
    uv_fingerprint: serde_json::Value,
    geometry_compatible: bool,
    uv_compatible: serde_json::Value,
    uv_missing_meshes: Vec<String>,
    unassigned_material_meshes: Vec<String>,
    missing_textures: Vec<String>,
    outputs: [Output; 1],
    preview: Preview,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Output {
    path: PathBuf,
    hash: String,
    format: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Preview {
    schema_version: u8,
    ok: bool,
    autoexec: String,
    foliage_mask: bool,
    derived_preview_only: bool,
    asset_guarded_import: bool,
    #[serde(rename = "inputSHA256")]
    input_sha256: String,
    #[serde(rename = "outputSHA256")]
    output_sha256: String,
    output_path: PathBuf,
    textures: Vec<TextureSize>,
    source_audit: Bindings,
    mesh_count: u64,
}

fn checked_audit(
    report: blender::WorkerReport,
    source: &str,
    baseline: &str,
    expected: &Path,
) -> R<MaterialAudit> {
    let r: Report = serde_json::from_slice(&report.bytes).map_err(|_| INVALID)?;
    let p = r.preview;
    let [entry] = r.outputs;
    if r.schema_version != 1
        || r.mode != "verify-preview"
        || !r.ok
        || r.autoexec != "disabled"
        || p.schema_version != 1
        || !p.ok
        || p.autoexec != "disabled"
        || p.foliage_mask
        || !p.derived_preview_only
        || !p.asset_guarded_import
        || p.input_sha256 != source
        || p.mesh_count != r.mesh_count
        || entry.format != "glb"
        || entry.path != expected
        || p.output_path != expected
        || entry.hash != p.output_sha256
    {
        return Err(INVALID.into());
    }
    let audit = MaterialAudit {
        source_sha256: r.source_hash,
        baseline_sha256: r.baseline_hash,
        preview_sha256: p.output_sha256,
        report_sha256: report.sha256,
        mesh_count: r.mesh_count,
        face_count: r.face_count,
        geometry_fingerprint: r.geometry_fingerprint,
        uv_fingerprint: match r.uv_fingerprint {
            serde_json::Value::Null => None,
            serde_json::Value::String(v) => Some(v),
            _ => return Err(INVALID.into()),
        },
        geometry_compatible: r.geometry_compatible,
        uv_compatible: match r.uv_compatible {
            serde_json::Value::Null => None,
            serde_json::Value::Bool(v) => Some(v),
            _ => return Err(INVALID.into()),
        },
        uv_missing_meshes: r.uv_missing_meshes,
        unassigned_material_meshes: r.unassigned_material_meshes,
        missing_textures: r.missing_textures,
        textures: p.textures,
        binding_proof: p.source_audit,
    };
    if !audit.valid(source, baseline, &entry.hash) {
        return Err(INVALID.into());
    }
    Ok(audit)
}

pub(crate) struct VerifiedMaterial {
    pub audit: MaterialAudit,
    pub preview: Arc<Vec<u8>>,
}

pub(crate) fn verify_material_return(
    input: File,
    size: u64,
    sha: &str,
    baseline: blender::MaterialBaseline<'_>,
) -> R<VerifiedMaterial> {
    let base = baseline.sha256;
    blender::material_checked_source(input, size, sha, baseline, |report, output| {
        let expected = output.join(PREVIEW_FILE);
        let audit = checked_audit(report, sha, base, &expected)?;
        let mut files = fs::read_dir(output).map_err(|_| INVALID)?;
        if crate::projects::directory(output).ok().as_deref() != Some(output)
            || files
                .next()
                .and_then(Result::ok)
                .is_none_or(|f| f.file_name() != PREVIEW_FILE)
            || files.next().is_some()
        {
            return Err("Expected exactly one checked material preview GLB.".into());
        }
        let file = crate::projects::open_regular_member(output, Path::new(PREVIEW_FILE))
            .map_err(|_| "Unable to open the checked material preview GLB.")?;
        let len = file.metadata().map_err(|_| INVALID)?.len();
        let scene =
            glb::load_sized_verified_stream(PREVIEW_FILE.into(), file, len, audit.preview_sha256())
                .map_err(
                    |_| "The material preview is not an exact supported self-contained GLB.",
                )?;
        if scene.triangles == 0
            || scene
                .images
                .iter()
                .any(|i| i.width() > LIMIT_PREVIEW || i.height() > LIMIT_PREVIEW)
        {
            return Err("The checked material preview has no visible triangles or exceeds its image limits.".into());
        }
        Ok(VerifiedMaterial {
            audit,
            preview: scene.bytes,
        })
    })
}

#[cfg(test)]
#[test]
fn combined_material_proof_keeps_warnings_but_refuses_invalid_evidence() {
    use serde_json::json;
    let source = "a".repeat(64);
    let base = "b".repeat(64);
    let proxy = "c".repeat(64);
    let report_sha = "d".repeat(64);
    let path = Path::new("/private-working-directory/outputs/preview.glb");
    let verify = |j: &serde_json::Value| {
        checked_audit(
            blender::WorkerReport {
                bytes: serde_json::to_vec(j).unwrap(),
                sha256: report_sha.clone(),
            },
            &source,
            &base,
            path,
        )
    };
    let proof = json!({"schemaVersion":1,"mode":"verify-preview","ok":true,"autoexec":"disabled",
        "sourceHash":source,"baselineHash":base,"meshCount":1,"faceCount":20,
        "geometryFingerprint":"e".repeat(64),"uvFingerprint":null,"geometryCompatible":false,"uvCompatible":null,
        "uvMissingMeshes":["Test prop"],"unassignedMaterialMeshes":["Test prop"],"missingTextures":[],
        "outputs":[{"format":"glb","path":path,"hash":proxy}],
        "preview":{"schemaVersion":1,"ok":true,"autoexec":"disabled","inputSHA256":source,
            "assetGuardedImport":true,"derivedPreviewOnly":true,"foliageMask":false,"meshCount":1,
            "outputSHA256":proxy,"outputPath":path,"textures":[],"sourceAudit":{
                "assetSourceMaterials":[],"assetProxyMaterials":[],"uv":[{"object":"Test prop","layers":[]}],
                "proxyOutputHash":proxy}}
    });
    let audit = verify(&proof).unwrap();
    let result = serde_json::to_value(audit.summary()).unwrap();
    assert_eq!(result["geometryCompatible"], false);
    assert_eq!(result["uvCompatible"], serde_json::Value::Null);
    assert_eq!(
        result["warnings"],
        json!([
            "missing-uv-layers",
            "missing-materials",
            "geometry-differs",
            "uv-comparison-unavailable"
        ])
    );
    let mut compatible = proof.clone();
    compatible["geometryCompatible"] = json!(true);
    compatible["uvCompatible"] = json!(true);
    compatible["uvFingerprint"] = json!("f".repeat(64));
    compatible["uvMissingMeshes"] = json!([]);
    compatible["preview"]["sourceAudit"]["uv"][0]["layers"] = json!(["UVMap"]);
    assert!(verify(&compatible).unwrap().summary().valid());
    for (pointer, bad) in [
        ("/baselineHash", json!("0".repeat(64))),
        ("/autoexec", json!("enabled")),
        ("/preview/derivedPreviewOnly", json!(false)),
        ("/outputs/0/path", json!("unrelated.glb")),
        (
            "/preview/sourceAudit/proxyOutputHash",
            json!("f".repeat(64)),
        ),
        (
            "/preview/textures",
            json!([{"name":"huge","originalSize":[5120,5120],"previewSize":[1500,1500]}]),
        ),
        ("/preview/sourceAudit/uv", json!([])),
        ("/uvCompatible", json!("false")),
        ("/faceCount", json!(750001)),
    ] {
        let mut damaged = proof.clone();
        *damaged.pointer_mut(pointer).unwrap() = bad;
        assert_eq!(verify(&damaged).unwrap_err(), INVALID, "{pointer}");
    }
}
