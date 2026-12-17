//! Optional, read-only Stage 16 interchange package. The approved GLB stays canonical.
use super::{
    groups::*,
    polish::{polish_request_observed, setup_polish},
    *,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SCRIPT: &str = "stage16_fbx.py";

pub(super) fn package_file(root: &Path, rel: &str, bytes: &[u8]) -> R<Value> {
    let path = root.join(rel);
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(err)?;
    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(err)?;
    drop(f);
    let h = digest(bytes);
    let (reopened, len) = crate::projects::checked_file(root, Path::new(rel))?;
    if len != bytes.len() as u64 || crate::projects::stream(reopened, io::sink(), len)?.1 != h {
        return Err("A final FBX package attachment failed read-back verification.".into());
    }
    Ok(json!({"path":rel,"sha256":h,"bytes":len}))
}

fn pbr_sidecar(root: &Path, source: &Artifact, dir: &Path) -> R<Vec<Value>> {
    let file = source.path(dir);
    let mut bytes = Vec::new();
    if crate::projects::stream(marked(&file)?, &mut bytes, source.bytes)?
        != (source.bytes, source.sha256.clone())
    {
        return Err("Approved GLB map source did not match Stage 16.".into());
    }
    pbr_sidecar_bytes(root, &bytes, &source.sha256)
}

pub(super) fn pbr_sidecar_bytes(root: &Path, bytes: &[u8], source_sha256: &str) -> R<Vec<Value>> {
    let raw = gltf::binary::Glb::from_slice(bytes).map_err(err)?;
    let document = gltf::Gltf::from_slice(&raw.json).map_err(err)?.document;
    let bin = raw
        .bin
        .as_deref()
        .ok_or("Approved GLB has no embedded map buffer.")?;
    if document.buffers().len() != 1
        || document
            .buffers()
            .any(|b| !matches!(b.source(), gltf::buffer::Source::Bin))
    {
        return Err("Approved GLB maps must be self-contained.".into());
    }
    fs::create_dir(root.join("pbr-maps")).map_err(err)?;
    let mut files = vec![];
    let mut stored = BTreeMap::new();
    let mut tex = |texture: gltf::Texture<'_>, uv: u32| -> R<Value> {
        let gltf::image::Source::View { view, mime_type } = texture.source().source() else {
            return Err("Approved GLB unexpectedly refers to external images.".into());
        };
        let end = view
            .offset()
            .checked_add(view.length())
            .ok_or("Invalid embedded map bounds.")?;
        let data = bin
            .get(view.offset()..end)
            .ok_or("Embedded map lies outside the approved GLB.")?;
        let ext = match mime_type {
            "image/png" if data.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
            "image/jpeg" if data.starts_with(b"\xff\xd8") => "jpg",
            _ => return Err("Unsupported embedded map encoding in Stage 16.".into()),
        };
        if data.is_empty() || data.len() > 128 * 1024 * 1024 {
            return Err("An approved PBR image is too large.".into());
        }
        let hash = digest(data);
        let path = format!("pbr-maps/{hash}.{ext}");
        if !stored.contains_key(&path) {
            files.push(package_file(root, &path, data)?);
            stored.insert(path.clone(), hash.clone());
        }
        let sampler = texture.sampler();
        Ok(json!({"path":path,"sha256":hash,"texCoord":uv,
            "wrapS":sampler.wrap_s().as_gl_enum(),"wrapT":sampler.wrap_t().as_gl_enum(),
            "minFilter":sampler.min_filter().map(|x|x.as_gl_enum()),
            "magFilter":sampler.mag_filter().map(|x|x.as_gl_enum())}))
    };
    let mut materials = vec![];
    for m in document.materials() {
        let p = m.pbr_metallic_roughness();
        materials.push(json!({
            "index":m.index(),"name":m.name().unwrap_or("Material"),
            "baseColorFactor":p.base_color_factor(),"metallicFactor":p.metallic_factor(),
            "roughnessFactor":p.roughness_factor(),"emissiveFactor":m.emissive_factor(),
            "alphaMode":match m.alpha_mode(){gltf::material::AlphaMode::Opaque=>"OPAQUE",
                gltf::material::AlphaMode::Mask=>"MASK",gltf::material::AlphaMode::Blend=>"BLEND"},
            "alphaCutoff":m.alpha_cutoff(),"doubleSided":m.double_sided(),
            "baseColor":p.base_color_texture().map(|t|tex(t.texture(),t.tex_coord())).transpose()?,
            "metallicRoughness":p.metallic_roughness_texture().map(|t|tex(t.texture(),t.tex_coord())).transpose()?,
            "normal":m.normal_texture().map(|t|tex(t.texture(),t.tex_coord()).map(|r|json!({"map":r,"scale":t.scale()}))).transpose()?,
            "occlusion":m.occlusion_texture().map(|t|tex(t.texture(),t.tex_coord()).map(|r|json!({"map":r,"strength":t.strength()}))).transpose()?,
            "emissive":m.emissive_texture().map(|t|tex(t.texture(),t.tex_coord())).transpose()?,
        }));
    }
    let descriptor=serde_json::to_vec_pretty(&json!({
        "format":1,"profile":"portable-reference-not-an-fbx-material-import",
        "approvedGlbSha256":source_sha256,"materialSource":"exact embedded image bytes from the approved GLB",
        "channelConvention":"glTF core: metallic in B, roughness in G, occlusion in R; base color and emissive use sRGB",
        "materials":materials,
    })).map_err(err)?;
    files.push(package_file(root, "pbr-materials.json", &descriptor)?);
    sync_dir(&root.join("pbr-maps"));
    Ok(files)
}

impl Route {
    pub fn export_final_fbx(&self, dir: &Path, destination: &Path) -> R<PathBuf> {
        self.export_final_fbx_observed(dir, destination, None)
    }

    pub(crate) fn export_final_fbx_observed(
        &self, dir: &Path, destination: &Path,
        spawned: Option<&mut dyn FnMut() -> R<()>>,
    ) -> R<PathBuf> {
        self.export_final_fbx_controlled(dir,destination,spawned,None)
    }

    pub(crate) fn export_final_fbx_controlled(
        &self, dir:&Path, destination:&Path,
        spawned:Option<&mut dyn FnMut()->R<()>>,
        control:Option<&super::blender_job_control::ExportControl>,
    )->R<PathBuf>{
        if let Some(control)=control{control.check()?;}
        if self.completed != 16 {
            return Err("Approve Stage 16 before exporting FBX.".into());
        }
        let c = self
            .final_candidate()
            .ok_or("Missing verified final GLB.")?;
        let target = dir_for_export(destination)?;
        if target.starts_with(dir.canonicalize().map_err(err)?) {
            return Err("Choose a destination outside the character folder.".into());
        }
        let _lock = self.guard(dir)?;
        self.verify_final(dir)?;
        let w = self
            .weight_candidate()
            .ok_or("Missing approved weight master.")?;
        let motion = if c.checked_clips == 0 {
            vec![]
        } else {
            let proof = json_read(&c.report.path(dir), 128 * 1024 * 1024)?;
            let info = &proof["audit"]["details"]["animationVerification"];
            let clips = info["clipTransforms"]
                .as_array()
                .ok_or("Missing approved motion evidence.")?;
            if clips.len() != c.checked_clips
                || clips.len() > 64
                || c.sampled_frames > 4096
                || c.sampled_frames.saturating_mul(c.bones) > 400_000
            {
                return Err(
                    "The approved animation inventory exceeds the bounded FBX profile.".into(),
                );
            }
            clips
                .iter()
                .map(|row| {
                    json!({"action":row["action"],"object":row["object"],
                "slot":row["sourceSlot"],"frames":row["sourceTimeMapping"]["frames"],
                "fps":row["sourceTimeMapping"]["fps"]})
                })
                .collect()
        };
        let profile = if motion.is_empty() {
            "bind-pose-skin"
        } else {
            "baked-action-skin"
        };
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-final-fbx-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        setup_polish(&work)?;
        for (name, data) in [
            (SCRIPT, include_str!("stage16_fbx.py")),
            ("fbx.py", include_str!("../workbench/fbx.py")),
            ("preflight.py", include_str!("../workbench/preflight.py")),
            (
                "validate_workflow.py",
                include_str!(
                    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/validate_workflow.py"
                ),
            ),
            (
                "export_candidate.py",
                include_str!(
                    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_candidate.py"
                ),
            ),
            (
                "export_selection.py",
                include_str!(
                    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_selection.py"
                ),
            ),
            (
                "export_validation.py",
                include_str!(
                    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_validation.py"
                ),
            ),
            (
                "gltf_weight_export.py",
                include_str!(
                    "../../../app/docs/skills/aetherflow-character-pipeline/scripts/gltf_weight_export.py"
                ),
            ),
        ] {
            fs::write(work.join(name), data).map_err(err)?;
        }
        let source = work.join("approved-weight-master.blend");
        copy_checked(&w.model.path(dir), &source, &w.model)?;
        let output = work.join("outputs/character.fbx");
        let mut req =
            json!({"input":source,"output":output,"inputHash":w.model.sha256,"motion":motion});
        let generated = polish_request_observed(&work, SCRIPT, "generate-final-fbx", &req, spawned, control)?;
        for k in ["outputHash", "sealedHash"] {
            if !valid_digest(text(&generated, k)?) {
                return Err("Missing staged FBX digest.".into());
            }
            req[k] = generated[k].clone();
        }
        req["disabledDriverLists"] = generated["disabledDriverLists"].clone();
        let proof = polish_request_observed(&work, SCRIPT, "verify-final-fbx", &req, None, control)?;
        let triangles = c.triangles as u64;
        if proof["outputHash"] != generated["outputHash"]
            || proof["profile"] != profile
            || proof["blenderReimported"] != true
            || proof["unityImportVerified"] != false
            || proof["sourceSaved"] != false
            || proof["clips"] != c.checked_clips
            || proof["sampledFrames"] != c.sampled_frames
            || proof["clipCoverage"].as_array().is_none_or(|rows| {
                rows.len() != motion.len()
                    || rows.iter().zip(&motion).any(|(checked, expected)| {
                        checked["action"] != expected["action"]
                            || checked["frames"]
                                != expected["frames"].as_array().map_or(0, Vec::len)
                            || checked["maxPoseDelta"]
                                .as_f64()
                                .is_none_or(|v| !(0.0..=0.002).contains(&v))
                    })
            })
            || proof["armatures"] != 1
            || proof["triangles"] != triangles
            || proof["sourceTriangleCount"] != triangles
            || proof["winding"]["sourceLoopTriangleMatches"] != triangles
            || proof["bones"] != c.bones
            || proof["cornerPositionsUvsNormalsMaterialsAndWeightsVerified"] != true
            || proof["maxRestTransformDelta"]
                .as_f64()
                .is_none_or(|x| !(0.0..=0.002).contains(&x))
            || proof["disabledDriverLists"] != generated["disabledDriverLists"]
            || proof["axisForward"] != "-Z"
            || proof["axisUp"] != "Y"
            || proof["globalScale"] != 1.0
        {
            return Err("Independent FBX reimport did not verify the approved geometry, UVs, weights and rig.".into());
        }
        let bundle = tempfile::Builder::new()
            .prefix(".Character-FBX-")
            .tempdir_in(&target)
            .map_err(err)?;
        let mut files = pbr_sidecar(bundle.path(), &c.glb, dir)?;
        let fbx = marked(&output)?;
        let bytes = fbx.metadata().map_err(err)?.len();
        if !(24..=MAX_MODEL).contains(&bytes) {
            return Err("Verified FBX file size is invalid.".into());
        }
        let mut input = vec![];
        fbx.take(MAX_MODEL + 1)
            .read_to_end(&mut input)
            .map_err(err)?;
        if !input.starts_with(b"Kaydara FBX Binary  \x00\x1a\x00")
            || digest(&input) != text(&proof, "outputHash")?
        {
            return Err("Verified FBX bytes changed before delivery.".into());
        }
        files.push(package_file(bundle.path(), "character.fbx", &input)?);
        files.push(package_file(
            bundle.path(),
            "fbx-verification.json",
            &serde_json::to_vec_pretty(&proof).map_err(err)?,
        )?);
        write_json(
            &bundle.path().join("manifest.json"),
            &json!({
                "format":1,"profile":profile,"model":"character.fbx","materialReference":"pbr-materials.json",
                "approvedGlbSha256":c.glb.sha256,"approvedWeightMasterSha256":w.model.sha256,
                "approvedFinalAuditSha256":c.report.sha256,"unityImportVerified":false,"clipsIncluded":c.checked_clips,"files":files,
            }),
        )?;
        self.verify_final(dir)?;
        if dir_for_export(&target)? != target {
            return Err("FBX destination changed before publication.".into());
        }
        if let Some(control)=control{control.begin_publish()?;}
        crate::asset_layout::publish_package(bundle, &target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_export_before_final_approval_even_for_an_existing_folder() {
        let d = tempfile::tempdir().unwrap();
        let err = Route::default()
            .export_final_fbx(d.path(), d.path())
            .unwrap_err();
        assert!(err.contains("Approve Stage 16"));
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "requires disposable Stage 15 with authored skeletal clips and local Blender 5.3"]
    fn real_animated_fbx_reopens_two_clips_without_changing_the_approved_master() {
        let d = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_ANIMATED_FBX_ROOT")
                .expect("disposable Stage 15 character with two known clips"),
        );
        let dest = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_ANIMATED_FBX_DEST").expect("absolute destination"),
        );
        let mut route = Route::open(&d).unwrap();
        assert_eq!(route.completed, 15);
        assert!(
            route
                .export_final_fbx(&d, &dest)
                .unwrap_err()
                .contains("Approve Stage 16")
        );
        route = route.prepare_final(&d).unwrap();
        let c = route.final_candidate().unwrap();
        assert_eq!((c.checked_clips, c.sampled_frames), (2, 36));
        let canonical = c.glb.clone();
        let refs = route.source.clone();
        route = route.advance(&d, &refs).unwrap();
        let before = fs::read(d.join(INDEX)).unwrap();
        let output = route.export_final_fbx(&d, &dest).unwrap();
        let manifest = json_read(&output.join("manifest.json"), 2 * 1024 * 1024).unwrap();
        assert_eq!(manifest["profile"], "baked-action-skin");
        assert_eq!(manifest["clipsIncluded"], 2);
        assert_eq!(manifest["approvedGlbSha256"], canonical.sha256);
        assert_eq!(manifest["unityImportVerified"], false);
        let audit = json_read(&output.join("fbx-verification.json"), 2 * 1024 * 1024).unwrap();
        assert_eq!(audit["sampledFrames"], 36);
        assert_eq!(audit["blenderReimported"], true);
        let coverage = audit["clipCoverage"].as_array().unwrap();
        for (name, count, source_start) in [("QA_Nod", 17, 31), ("QA_Turn", 19, 3)] {
            let row = coverage.iter().find(|r| r["action"] == name).unwrap();
            assert_eq!(row["frames"], count);
            assert_eq!(row["sourceStart"].as_f64(), Some(source_start as f64));
            assert!(row["maxPoseDelta"].as_f64().unwrap() < 0.002);
        }
        check_artifact(&d, &canonical).unwrap();
        check_artifact(&d, &route.weight_candidate().unwrap().model).unwrap();
        assert_eq!(fs::read(d.join(INDEX)).unwrap(), before);
        println!("FBX clips verified: {} {:?}", output.display(), coverage);
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and completed Stage 16 native fixture"]
    fn real_final_fbx_package_preserves_rig_and_does_not_change_approvals() {
        let d = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_FINAL_FBX_ROOT")
                .expect("absolute Stage 16 character root"),
        );
        let target = PathBuf::from(
            std::env::var_os("AETHERFLOW_QA_FINAL_FBX_DEST").expect("absolute destination"),
        );
        let before = fs::read(d.join(INDEX)).unwrap();
        let route = Route::open(&d).unwrap();
        let source = route.weight_candidate().unwrap().model.clone();
        let canonical = route.final_candidate().unwrap().glb.clone();
        let output = route.export_final_fbx(&d, &target).unwrap();
        let manifest = json_read(&output.join("manifest.json"), 2 * 1024 * 1024).unwrap();
        assert_eq!(manifest["approvedGlbSha256"], canonical.sha256);
        assert_eq!(manifest["approvedWeightMasterSha256"], source.sha256);
        assert_eq!(manifest["clipsIncluded"], 0);
        let audit = json_read(&output.join("fbx-verification.json"), 2 * 1024 * 1024).unwrap();
        assert_eq!(
            (
                audit["triangles"].as_u64(),
                audit["bones"].as_u64(),
                audit["embeddedImages"].as_u64()
            ),
            (Some(75764), Some(6), Some(7))
        );
        let (proof, model) = crate::workbench::inspect(&output.join("character.fbx")).unwrap();
        assert_eq!(proof.bone_count, 6);
        assert_eq!(model.triangles, 75764);
        assert_eq!(model.images.len(), 7);
        let maps = json_read(&output.join("pbr-materials.json"), 2 * 1024 * 1024).unwrap();
        assert_eq!(maps["approvedGlbSha256"], canonical.sha256);
        assert_eq!(maps["materials"].as_array().unwrap().len(), 7);
        for f in manifest["files"].as_array().unwrap() {
            let path = output.join(f["path"].as_str().unwrap());
            assert_eq!(
                digest(&fs::read(path).unwrap()),
                f["sha256"].as_str().unwrap()
            );
        }
        assert_eq!(fs::read(d.join(INDEX)).unwrap(), before);
        check_artifact(&d, &source).unwrap();
        check_artifact(&d, &canonical).unwrap();
        println!("FBX package validated: {}", output.display());
    }
}
