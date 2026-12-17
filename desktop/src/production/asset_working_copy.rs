//! Offline, independently verified working copy of one approved static asset.
use super::{
    groups::{text, write_json},
    static_copy_kernel::{Runner, Step},
    *,
};
use crate::{projects, workbench_asset::Opened};
use serde_json::{Value, json};

const SCRIPT: &str = "asset_working_copy.py";

pub(super) fn closed_static(bytes: &[u8]) -> R<()> {
    let doc = gltf::Gltf::from_slice(bytes).map_err(err)?;
    if doc.scenes().len() != 1
        || doc.animations().len() != 0
        || doc.skins().len() != 0
        || doc.cameras().len() != 0
        || doc.extensions_used().next().is_some()
        || doc.buffers().len() != 1
        || doc
            .buffers()
            .any(|b| !matches!(b.source(), gltf::buffer::Source::Bin))
        || doc.images().len() > 64
        || doc.images().any(|i| {
            !matches!(
                i.source(),
                gltf::image::Source::View {
                    mime_type: "image/png" | "image/jpeg",
                    ..
                }
            )
        })
        || doc.meshes().flat_map(|m| m.primitives()).any(|p| {
            use gltf::mesh::Semantic::*;
            p.mode() != gltf::mesh::Mode::Triangles
                || p.morph_targets().len() != 0
                || p.attributes().any(|(attr, _)| {
                    !matches!(attr, Positions | Normals | Colors(0) | TexCoords(0..=3))
                })
        })
    {
        return Err("Working copy requires one static core triangle GLB scene with local PNG/JPEG images. Rigs, animation, extra attributes, extensions and external files are unsupported.".into());
    }
    Ok(())
}

pub(crate) fn export_asset_working_copy(source: &Opened, dest: &Path) -> R<PathBuf> {
    export_with_hook(source, dest, || Ok(()))
}

fn export_with_hook(
    source: &Opened,
    dest: &Path,
    before_publish: impl FnOnce() -> R<()>,
) -> R<PathBuf> {
    source.check_approved_current()?;
    let target = projects::directory(dest)?;
    if projects::reserved_storage(&target) || target.starts_with(&source.request.root) {
        return Err("Choose an existing folder outside projects and backups.".into());
    }

    let data = source.encoded();
    let StaticBaseline {
        raw,
        output_hash,
        scene_hash,
        proof,
    } = verified_baseline(data, &source.request.digest, false)?;
    let stage = tempfile::Builder::new()
        .prefix(".Asset-Working-Copy-")
        .tempdir_in(&target)
        .map_err(err)?;
    let attachment = |name, bytes| super::final_fbx::package_file(stage.path(), name, bytes);
    let files = vec![
        attachment("source.glb", data)?,
        attachment("baseline.blend", &raw)?,
        attachment("working.blend", &raw)?,
        attachment(
            "verification.json",
            &serde_json::to_vec_pretty(&proof).map_err(err)?,
        )?,
    ];
    let manifest: Value = json!({
        "schemaVersion": 1, "type": "aetherflow-static-asset-working-copy",
        "projectId": source.project_id(), "assetId": source.request.asset, "assetName": source.title,
        "glbSha256": source.request.digest, "slotAtCreation": "current",
        "sourceModel": "source.glb", "baselineModel": "baseline.blend", "editableModel": "working.blend",
        "baselineSha256": output_hash, "sourceSceneSha256": scene_hash,
        "verification": "verification.json", "files": files,
        "instructions": "Edit working.blend only. Leave baseline.blend and source.glb unchanged. No model was registered, submitted or approved by this export."
    });
    write_json(&stage.path().join("manifest.json"), &manifest)?;

    before_publish()?;
    source.with_note_target(|| {
        source.check_approved_current()?;
        if projects::directory(&target)? != target || projects::reserved_storage(&target) {
            return Err("Working-copy destination changed before publication.".into());
        }
        crate::asset_layout::publish_package(stage, &target)
    })
}

/// Stock import/independent reopen evidence, without assuming any particular
/// catalog, draft, or current slot owns the approved input.
pub(super) struct StaticBaseline {
    pub raw: Vec<u8>,
    pub output_hash: String,
    pub scene_hash: String,
    pub proof: Value,
}

pub(super) fn verified_baseline(
    data: &[u8],
    source_sha: &str,
    isolated: bool,
) -> R<StaticBaseline> {
    if !valid_digest(source_sha) || digest(data) != source_sha {
        return Err("The approved GLB bytes did not match their source digest.".into());
    }
    if data.len() as u64 > MAX_MODEL {
        return Err("Approved GLB exceeds the working-copy source size limit.".into());
    }
    closed_static(data)?;
    let scene = crate::glb::parse_staged_bytes("working-copy.glb".into(), data.to_vec())?;
    if scene.triangles == 0 || scene.triangles > 250_000 || scene.images.len() > 64 {
        return Err("Working copy supports up to 250,000 triangles and 64 embedded images.".into());
    }
    let triangles = scene.triangles;
    drop(scene);

    let private = tempfile::Builder::new()
        .prefix("aetherflow-asset-working-copy-")
        .tempdir()
        .map_err(err)?;
    let work = private.path().canonicalize().map_err(err)?;
    let runner = Runner::prepare(&work, isolated)?;
    fs::write(work.join(SCRIPT), include_str!("asset_working_copy.py")).map_err(err)?;
    let input = work.join("approved.glb");
    fs::write(&input, data).map_err(err)?;
    let output = work.join("outputs/baseline.blend");
    let mut request = json!({"input": input, "output": output, "inputHash": source_sha,
                             "triangles": triangles});
    let generated = runner.step(&work, Step::GenerateBaseline, &request)?;
    let output_hash = text(&generated, "outputHash")?;
    let scene_hash = text(&generated, "sourceSceneSha256")?;
    if !valid_digest(output_hash) || !valid_digest(scene_hash) {
        return Err("Blender did not return valid working-copy digests.".into());
    }
    request["outputHash"] = json!(output_hash);
    request["sourceSceneSha256"] = json!(scene_hash);
    let proof = runner.step(&work, Step::VerifyBaseline, &request)?;
    if proof["outputHash"] != output_hash
        || proof["sourceSceneSha256"] != scene_hash
        || proof["triangles"] != triangles
        || proof["blenderReopened"] != true
        || proof["geometryUvNormalsMaterialNamesVerified"] != true
        || !proof["packedImages"].is_object()
        || !proof["objectNames"].is_array()
    {
        return Err("Independent Blender verification failed for the working copy.".into());
    }
    let mut raw = Vec::new();
    let f = marked(&output)?;
    let len = f.metadata().map_err(err)?.len();
    if !(16..=MAX_MODEL).contains(&len)
        || projects::stream(f, &mut raw, len)?.1 != output_hash
        || !raw.starts_with(b"BLENDER")
    {
        return Err("Verified Blender baseline bytes changed or are not a supported BLEND.".into());
    }

    Ok(StaticBaseline {
        raw,
        output_hash: output_hash.into(),
        scene_hash: scene_hash.into(),
        proof,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{Catalog, Kind},
        workbench_asset::Request,
        workspace::Slot,
    };

    #[test]
    fn refuses_unapproved_assets_pending_revision_and_wrong_card_before_blender() {
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Asset editable copy preflight").unwrap();
        let data = crate::assets_catalog::tests::triangle(1.);
        let (catalog, review) = Catalog::default()
            .add(&project.root, "Plain.glb", Kind::Prop, &data)
            .unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(&project.root);
        let source = Request {
            root: project.root.clone(),
            asset: card.id.clone(),
            slot: Slot::Current,
            digest: review.current.as_ref().unwrap().id().into(),
        };
        let opened = source.clone().open().unwrap().0;
        let dest = temp.path().join("out");
        fs::create_dir(&dest).unwrap();
        assert!(
            export_asset_working_copy(&opened, &dest)
                .unwrap_err()
                .contains("approved Current")
        );
        assert!(
            Request {
                asset: "asset-XxNx02".into(),
                ..source.clone()
            }
            .open()
            .is_err()
        );
        let _catalog = catalog
            .approve(&project.root, &card.id, &source.digest)
            .unwrap();
        let (staged, _) = review
            .stage(
                &folder,
                "Pending.glb",
                &crate::assets_catalog::tests::triangle(2.),
            )
            .unwrap();
        let candidate = Request {
            slot: Slot::Candidate,
            digest: staged.candidate.as_ref().unwrap().id().into(),
            ..source.clone()
        }
        .open()
        .unwrap()
        .0;
        assert!(
            export_asset_working_copy(&candidate, &dest)
                .unwrap_err()
                .contains("approved Current")
        );
        assert!(
            export_asset_working_copy(&opened, &dest)
                .unwrap_err()
                .contains("approved Current")
        );
        staged.keep(&folder).unwrap();
        assert!(
            export_asset_working_copy(&opened, &project.root)
                .unwrap_err()
                .contains("outside")
        );
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "requires Blender 5.3 and a closed textured static GLB"]
    fn real_asset_working_copy_preserves_packed_maps_and_never_promotes() {
        let raw = fs::read(std::env::var_os("AETHERFLOW_QA_ASSET_MAP_GLB").unwrap()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Asset working copy").unwrap();
        let (catalog, review) = Catalog::default()
            .add(&project.root, "Lantern.glb", Kind::Prop, &raw)
            .unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(&project.root);
        let rev = review.current.as_ref().unwrap();
        let model = rev.path(&folder);
        let input = Request {
            root: project.root.clone(),
            asset: card.id.clone(),
            slot: Slot::Current,
            digest: rev.id().into(),
        };
        let _catalog = catalog
            .approve(&project.root, &card.id, &input.digest)
            .unwrap();
        let before_catalog = fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap();
        let before_review = fs::read(folder.join("review.json")).unwrap();
        let dest = temp.path().join("out");
        fs::create_dir(&dest).unwrap();

        let opened = input.clone().open().unwrap().0;
        let mut damaged = raw.clone();
        damaged[25] ^= 1;
        fs::write(&model, damaged).unwrap();
        assert!(export_asset_working_copy(&opened, &dest).is_err());
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        fs::write(&model, &raw).unwrap();
        let opened = input.clone().open().unwrap().0;

        let path = export_asset_working_copy(&opened, &dest).unwrap();
        let doc =
            super::super::groups::json_read(&path.join("manifest.json"), 2 * 1024 * 1024).unwrap();
        assert_eq!(doc["slotAtCreation"], "current");
        assert_eq!(doc["glbSha256"], rev.id());
        assert_eq!(doc["assetId"], card.id);
        assert_eq!(fs::read(path.join("source.glb")).unwrap(), raw);
        let proof =
            super::super::groups::json_read(&path.join("verification.json"), 2 * 1024 * 1024)
                .unwrap();
        assert_eq!(proof["triangles"], 1748);
        assert_eq!(proof["objectNames"].as_array().unwrap().len(), 16);
        assert_eq!(proof["packedImages"].as_object().unwrap().len(), 3);
        assert!(proof["originalMaterialMaps"]["Textured bronze"]["normal"]["sha256"].is_string());
        assert_eq!(
            proof["originalMaterialMaps"]["Textured bronze"]["normal"]["texCoord"],
            0
        );
        assert_eq!(proof["geometryUvNormalsMaterialNamesVerified"], true);
        let baseline = fs::read(path.join("baseline.blend")).unwrap();
        assert_eq!(fs::read(path.join("working.blend")).unwrap(), baseline);
        for item in doc["files"].as_array().unwrap() {
            let bytes = fs::read(path.join(item["path"].as_str().unwrap())).unwrap();
            assert_eq!(item["sha256"], digest(&bytes));
        }
        // Separate file, not a symlink/hardlink between source, baseline and work.
        fs::write(path.join("working.blend"), b"An external edit").unwrap();
        assert_eq!(fs::read(path.join("baseline.blend")).unwrap(), baseline);
        assert_eq!(fs::read(&model).unwrap(), raw);
        assert_eq!(fs::read(folder.join("review.json")).unwrap(), before_review);
        assert_eq!(
            fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap(),
            before_catalog
        );

        let attempt = export_with_hook(&opened, &dest, || {
            review.stage(
                &folder,
                "New candidate.glb",
                &crate::assets_catalog::tests::triangle(2.),
            )?;
            Ok(())
        });
        assert!(attempt.unwrap_err().contains("pending Candidate"));
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        assert_eq!(fs::read(&model).unwrap(), raw);
        assert_eq!(
            fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap(),
            before_catalog
        );
    }
}
