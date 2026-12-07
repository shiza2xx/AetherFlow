//! Read-only export of a single approved static Assets card.
use super::{
    final_fbx::{package_file, pbr_sidecar_bytes},
    groups::{dir_for_export, json_read, text, write_json},
    polish::{polish_request, setup_polish},
    *,
};
use crate::{assets_catalog::Catalog, workspace::Review};
use serde_json::{Value, json};

const SCRIPT: &str = "asset_fbx.py";

fn current(
    root: &Path,
    catalog: &Catalog,
    id: &str,
    expected: &str,
) -> R<(PathBuf, String, Review)> {
    let a = catalog
        .get(id)
        .ok_or("No asset with this ID in the project.")?;
    let card = a.path(root);
    let review = Review::open(&card)?;
    if !a.export_ready(&review) || review.current.as_ref().is_none_or(|r| r.id() != expected) {
        return Err(
            "Approve the exact Current asset and resolve any pending Candidate before export."
                .into(),
        );
    }
    Ok((card, a.name.clone(), review))
}

fn read_exact_glb(card: &Path, expected: &str) -> R<Vec<u8>> {
    if !valid_digest(expected) {
        return Err("Missing exact approved asset digest.".into());
    }
    let file = PathBuf::from("objects").join(format!("{expected}.glb"));
    let (reader, len) = crate::projects::checked_file(card, &file)?;
    if len == 0 || len > MAX_MODEL {
        return Err("Approved asset exceeds the GLB export limit.".into());
    }
    let mut bytes = vec![];
    if crate::projects::stream(reader, &mut bytes, len)? != (len, expected.into()) {
        return Err("Approved asset bytes have changed.".into());
    }
    Ok(bytes)
}

pub(crate) fn export_asset_fbx(
    root: &Path,
    id: &str,
    expected: &str,
    destination: &Path,
) -> R<PathBuf> {
    let (card, name, _) = current(root, &Catalog::open(root)?, id, expected)?;
    let target = dir_for_export(destination)?;
    if target.starts_with(root.canonicalize().map_err(err)?) {
        return Err("Choose a destination outside the project folder.".into());
    }
    let bytes = read_exact_glb(&card, expected)?;
    let doc = gltf::Gltf::from_slice(&bytes).map_err(err)?;
    if doc.animations().len() != 0
        || doc.skins().len() != 0
        || doc.cameras().len() != 0
        || doc.extensions_used().next().is_some()
        || doc
            .meshes()
            .flat_map(|m| m.primitives())
            .any(|p| p.mode() != gltf::mesh::Mode::Triangles || p.morph_targets().len() != 0)
    {
        return Err("Assets FBX requires a core static triangle GLB without rigs, animation, morphs, cameras or extensions.".into());
    }
    if doc.buffers().len() != 1
        || doc
            .buffers()
            .any(|b| !matches!(b.source(), gltf::buffer::Source::Bin))
        || doc
            .images()
            .any(|i| !matches!(i.source(), gltf::image::Source::View { .. }))
    {
        return Err("Approved GLB must contain all its geometry and texture bytes.".into());
    }
    drop(doc);
    let scene = crate::glb::parse_staged_bytes(name.clone().into(), bytes)?;
    if scene.triangles > 250_000 || scene.images.len() > 64 {
        return Err(
            "Assets FBX verification supports up to 250,000 triangles and 64 images.".into(),
        );
    }

    let temp = tempfile::Builder::new()
        .prefix("aetherflow-asset-fbx-")
        .tempdir()
        .map_err(err)?;
    let work = temp.path().canonicalize().map_err(err)?;
    setup_polish(&work)?;
    for (name, code) in [
        (SCRIPT, include_str!("asset_fbx.py")),
        ("fbx.py", include_str!("../workbench/fbx.py")),
        (
            "validate_workflow.py",
            include_str!(
                "../../../app/docs/skills/aetherflow-character-pipeline/scripts/validate_workflow.py"
            ),
        ),
    ] {
        fs::write(work.join(name), code).map_err(err)?;
    }
    let input = work.join("approved.glb");
    fs::write(&input, &*scene.bytes).map_err(err)?;
    let output = work.join("outputs/asset.fbx");
    let mut req = json!({"input":input,"output":output,"inputHash":expected});
    let generated = polish_request(&work, SCRIPT, "generate-asset-fbx", &req)?;
    let output_hash = text(&generated, "outputHash")?;
    if !valid_digest(output_hash) {
        return Err("Missing generated asset FBX digest.".into());
    }
    req["outputHash"] = json!(output_hash);
    let proof = polish_request(&work, SCRIPT, "verify-asset-fbx", &req)?;
    if proof["sourceHash"] != expected
        || proof["outputHash"] != output_hash
        || proof["triangles"] != scene.triangles
        || proof["winding"]["sourceLoopTriangleMatches"] != scene.triangles
        || proof["cornerPositionsUvsNormalsMaterialsVerified"] != true
        || proof["blenderReimported"] != true
        || !proof["embeddedMapsByMaterial"].is_object()
    {
        return Err("Independent Blender FBX reimport did not verify the static asset.".into());
    }

    let stage = tempfile::Builder::new()
        .prefix(".Asset-FBX-")
        .tempdir_in(&target)
        .map_err(err)?;
    let mut files = pbr_sidecar_bytes(stage.path(), &scene.bytes, expected)?;
    let fbx = marked(&output)?;
    let size = fbx.metadata().map_err(err)?.len();
    if !(40..=MAX_MODEL).contains(&size) {
        return Err("Verified FBX file size is invalid.".into());
    }
    let mut raw = vec![];
    if crate::projects::stream(fbx, &mut raw, size)? != (size, output_hash.into())
        || !raw.starts_with(b"Kaydara FBX Binary  \x00\x1a\x00")
    {
        return Err("Verified FBX bytes changed before delivery.".into());
    }
    files.push(package_file(stage.path(), "asset.fbx", &raw)?);
    let map_table = json_read(&stage.path().join("pbr-materials.json"), 2 * 1024 * 1024)?;
    let expected_maps = map_table["materials"]
        .as_array()
        .ok_or("Missing source materials.")?
        .iter()
        .flat_map(|m| {
            [
                m["baseColor"]["sha256"].as_str(),
                m["normal"]["map"]["sha256"].as_str(),
            ]
        })
        .flatten()
        .collect::<std::collections::BTreeSet<_>>();
    let reported_maps = proof["embeddedMapsByMaterial"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|v| ["Base Color", "Normal"].map(|k| v[k].as_str()))
        .flatten()
        .collect::<std::collections::BTreeSet<_>>();
    if reported_maps != expected_maps {
        return Err("Embedded FBX textures did not match the exact GLB texture bytes.".into());
    }
    files.push(package_file(
        stage.path(),
        "fbx-verification.json",
        &serde_json::to_vec_pretty(&proof).map_err(err)?,
    )?);
    let manifest: Value = json!({"format":1,"profile":"static-asset",
        "assetId":id,"assetName":name,"approvedGlbSha256":expected,"model":"asset.fbx",
        "materialReference":"pbr-materials.json","unityImportVerified":false,"files":files});
    write_json(&stage.path().join("manifest.json"), &manifest)?;

    let catalog = Catalog::open(root)?;
    let _catalog_lock = catalog.lock(root)?;
    let (latest, label, review) = current(root, &catalog, id, expected)?;
    let _review_lock = review.lock(&latest)?;
    if card != latest || label != name || dir_for_export(&target)? != target {
        return Err("Asset or destination changed before export publication.".into());
    }
    let rel = PathBuf::from("objects").join(format!("{expected}.glb"));
    let (original, len) = crate::projects::checked_file(&latest, &rel)?;
    if len != scene.bytes.len() as u64
        || crate::projects::stream(original, io::sink(), len)?.1 != expected
    {
        return Err("Approved model changed during export.".into());
    }
    crate::asset_layout::publish_package(stage, &target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets_catalog::{Kind, PendingAsset, tests::triangle};

    fn setup(root: &Path, file: &Path) -> (Catalog, String, String) {
        let pending = PendingAsset::from_path(file.into(), Kind::Prop).unwrap();
        let (catalog, reviews) = Catalog::default().import_batch(root, &[pending]).unwrap();
        let id = catalog.entries[0].id.clone();
        let sha = reviews[&id].current.as_ref().unwrap().id().to_owned();
        (catalog, id, sha)
    }

    #[test]
    fn refuses_unapproved_stale_candidate_and_corrupt_assets_without_delivery() {
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let input = out.path().join("Asset.glb");
        fs::write(&input, triangle(1.)).unwrap();
        let (catalog, id, sha) = setup(root.path(), &input);
        let dest = out.path().join("delivery");
        fs::create_dir(&dest).unwrap();
        assert!(
            export_asset_fbx(root.path(), &id, &sha, &dest)
                .unwrap_err()
                .contains("Approve")
        );
        let catalog = catalog.approve(root.path(), &id, &sha).unwrap();
        assert!(
            export_asset_fbx(root.path(), &id, &"1".repeat(64), &dest)
                .unwrap_err()
                .contains("Approve")
        );
        let card = catalog.get(&id).unwrap().path(root.path());
        let review = Review::open(&card).unwrap();
        let path = review.current.as_ref().unwrap().path(&card);
        fs::write(&path, triangle(3.)).unwrap();
        assert!(
            export_asset_fbx(root.path(), &id, &sha, &dest)
                .unwrap_err()
                .contains("bytes have changed")
        );
        fs::write(&path, triangle(1.)).unwrap();
        review.stage(&card, "Next.glb", &triangle(2.)).unwrap();
        assert!(
            export_asset_fbx(root.path(), &id, &sha, &dest)
                .unwrap_err()
                .contains("Approve")
        );
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "Requires Blender 5.3 and a real static textured Assets GLB"]
    fn real_asset_fbx_export_reopens_and_keeps_source_bytes() {
        let fixture = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_EXPORT_GLB").unwrap());
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let (catalog, id, sha) = setup(root.path(), &fixture);
        let catalog = catalog.approve(root.path(), &id, &sha).unwrap();
        let card = catalog.get(&id).unwrap().path(root.path());
        let review = Review::open(&card).unwrap();
        let source = review.current.as_ref().unwrap().path(&card);
        let package = export_asset_fbx(root.path(), &id, &sha, out.path()).unwrap();
        let proof = json_read(&package.join("fbx-verification.json"), 2 * 1024 * 1024).unwrap();
        let manifest = json_read(&package.join("manifest.json"), 2 * 1024 * 1024).unwrap();
        let mats = json_read(&package.join("pbr-materials.json"), 2 * 1024 * 1024).unwrap();
        assert_eq!(proof["sourceHash"], sha);
        assert_eq!(proof["triangles"], 1748);
        assert_eq!(proof["packedImages"], 2);
        assert_eq!(proof["blenderReimported"], true);
        assert_eq!(manifest["unityImportVerified"], false);
        assert_eq!(manifest["approvedGlbSha256"], sha);
        assert_eq!(mats["approvedGlbSha256"], sha);
        for f in manifest["files"].as_array().unwrap() {
            let bytes = fs::read(package.join(f["path"].as_str().unwrap())).unwrap();
            assert_eq!(f["bytes"], bytes.len());
            assert_eq!(f["sha256"], digest(&bytes));
        }
        assert_eq!(fs::read(&source).unwrap(), fs::read(&fixture).unwrap());
        assert_eq!(Catalog::open(root.path()).unwrap(), catalog);
        assert_eq!(Review::open(&card).unwrap(), review);
    }
}
