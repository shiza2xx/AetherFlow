//! Construct a Candidate by replacing only one audited packed GLB image.
use super::*;
use crate::{
    workbench::{ManagedMap, MapRole},
    workbench_asset::Opened,
    workspace::Review,
};
use gltf::binary::Glb;
use serde_json::{Value, json};
use std::borrow::Cow;

fn one_image_binding(doc: &gltf::Gltf, map: &ManagedMap) -> R<()> {
    if doc.extensions_used().next().is_some()
        || doc.buffers().len() != 1
        || doc
            .buffers()
            .any(|b| !matches!(b.source(), gltf::buffer::Source::Bin))
    {
        return Err("Texture return requires a closed core GLB without extension bindings.".into());
    }
    let owners: Vec<_> = doc
        .textures()
        .filter(|t| t.source().index() == map.image_index)
        .map(|t| t.index())
        .collect();
    let [owner] = owners.as_slice() else {
        return Err("The selected source image is shared or missing.".into());
    };
    let mut links = Vec::new();
    for mat in doc.materials() {
        let pbr = mat.pbr_metallic_roughness();
        for (role, binding) in [
            (
                "baseColor",
                pbr.base_color_texture()
                    .map(|t| (t.texture().index(), t.tex_coord())),
            ),
            (
                "normal",
                mat.normal_texture()
                    .map(|t| (t.texture().index(), t.tex_coord())),
            ),
            (
                "metallicRoughness",
                pbr.metallic_roughness_texture()
                    .map(|t| (t.texture().index(), t.tex_coord())),
            ),
            (
                "occlusion",
                mat.occlusion_texture()
                    .map(|t| (t.texture().index(), t.tex_coord())),
            ),
            (
                "emissive",
                mat.emissive_texture()
                    .map(|t| (t.texture().index(), t.tex_coord())),
            ),
        ] {
            if let Some((index, uv)) = binding
                && index == *owner
            {
                links.push((mat.index(), role, uv));
            }
        }
    }
    let role = match map.request.channel {
        MapRole::BaseColor => "baseColor",
        MapRole::Normal => "normal",
    };
    if links != [(Some(map.material_index), role, map.tex_coord)] {
        return Err(
            "The source image is not exclusive to the audited material and channel.".into(),
        );
    }
    Ok(())
}

pub(super) fn extension_bindings(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(extension_bindings),
        Value::Object(o) => o.iter().any(|(k, v)| {
            if k == "extensions" {
                !matches!(v,Value::Object(d) if d.is_empty())
            } else if k == "extras" {
                false
            } else {
                extension_bindings(v)
            }
        }),
        _ => false,
    }
}

fn replaced_glb(source: &Opened, map: &ManagedMap, replacement: &[u8]) -> R<Vec<u8>> {
    replace_verified_glb_texture(source.encoded(), &source.request.digest, map, replacement)
}

pub(crate) fn replace_verified_glb_texture(
    encoded:&[u8], source_sha256:&str, map: &ManagedMap, replacement: &[u8],
) -> R<Vec<u8>> {
    if !map.bounded(source_sha256) || digest(encoded) != source_sha256 {
        return Err("This map is not from the exact approved GLB.".into());
    }
    map.verify_encoded(encoded)?;
    let original = Glb::from_slice(encoded).map_err(err)?;
    if original.header.length as usize != encoded.len() {
        return Err("The source GLB has bytes outside its declared container.".into());
    }
    let original_doc = gltf::Gltf::from_slice(&original.json).map_err(err)?;
    one_image_binding(&original_doc, map)?;
    let image = original_doc
        .images()
        .nth(map.image_index)
        .ok_or("The audited image index is missing.")?;
    let gltf::image::Source::View { view, mime_type } = image.source() else {
        return Err("Only an embedded PNG or JPEG can be replaced.".into());
    };
    let expected = match mime_type {
        "image/png" => image::ImageFormat::Png,
        "image/jpeg" => image::ImageFormat::Jpeg,
        _ => return Err("Only an embedded PNG or JPEG can be replaced.".into()),
    };
    if image::guess_format(replacement).map_err(err)? != expected
        || replacement.len() > 64 * 1024 * 1024
    {
        return Err("Audit bytes do not match the selected image encoding and size limit.".into());
    }
    let old_bin = original
        .bin
        .as_deref()
        .ok_or("The source GLB has no binary chunk.")?;
    let declared = original_doc
        .buffers()
        .next()
        .ok_or("Missing source buffer.")?
        .length();
    if old_bin.len() % 4 != 0 || declared > old_bin.len() || old_bin.len() - declared > 3 {
        return Err("The source GLB buffer and padding are inconsistent.".into());
    }
    // Keep source JSON numbers at their full decimal precision. Converting
    // transform/accessor values through f64 would rewrite unrelated math.
    let raw: Value = serde_json::from_slice(&original.json).map_err(err)?;
    if extension_bindings(&raw) {
        return Err("Texture return does not reinterpret extension bindings.".into());
    }
    let mut json = raw.clone();
    let views = json["bufferViews"]
        .as_array_mut()
        .ok_or("Missing source buffer views.")?;
    let new_index = views.len();
    let name = json!({"buffer":0, "byteOffset":old_bin.len(), "byteLength":replacement.len()});
    // Appending instead of relocating guarantees the previous BIN is a byte-for-byte prefix;
    // no existing geometry, padding, colors, normals or other images are rewritten.
    views.push(name.clone());
    json["images"][map.image_index]["bufferView"] = new_index.into();
    let added = old_bin
        .len()
        .checked_add(replacement.len())
        .ok_or("Texture size exceeds GLB.")?;
    json["buffers"][0]["byteLength"] = added.into();
    let blob = serde_json::to_vec(&json).map_err(err)?;
    if added
        .checked_add(blob.len() + 32)
        .is_none_or(|n| n as u64 > crate::glb::MAX_FILE)
    {
        return Err("The texture Candidate exceeds the GLB byte budget.".into());
    }
    let mut bin = Vec::with_capacity(added.next_multiple_of(4));
    bin.extend_from_slice(old_bin);
    bin.extend_from_slice(replacement);
    let output = Glb {
        header: original.header,
        json: Cow::Owned(blob),
        bin: Some(Cow::Owned(bin)),
    }
    .to_vec()
    .map_err(err)?;

    let reread = Glb::from_slice(&output).map_err(err)?;
    let reread_bin = reread
        .bin
        .as_deref()
        .ok_or("Candidate is missing its binary chunk.")?;
    let doc = gltf::Gltf::from_slice(&reread.json).map_err(err)?;
    one_image_binding(&doc, map)?;
    let mut semantics: Value = serde_json::from_slice(&reread.json).map_err(err)?;
    if reread_bin.get(..old_bin.len()) != Some(old_bin)
        || reread_bin.get(old_bin.len()..added) != Some(replacement)
        || reread_bin
            .get(added..)
            .is_none_or(|pad| pad.len() > 3 || pad.iter().any(|v| *v != 0))
        || semantics["images"][map.image_index]["bufferView"] != new_index
        || semantics["buffers"][0]["byteLength"] != added
        || semantics["bufferViews"]
            .as_array_mut()
            .and_then(|views| views.pop())
            != Some(name)
    {
        return Err(
            "Candidate did not retain the exact approved binary data and audited image.".into(),
        );
    }
    semantics["images"][map.image_index]["bufferView"] = view.index().into();
    semantics["buffers"][0]["byteLength"] = declared.into();
    if semantics != raw {
        return Err("Candidate changed another protected GLB binding or property.".into());
    }
    Ok(output)
}

pub(crate) fn submit_texture_candidate(
    source: &Opened,
    map: &ManagedMap,
    audit: &super::asset_copy_audit::Audit,
) -> R<(Review, crate::glb::Scene)> {
    submit_with_hook(source, map, audit, || Ok(()))
}

fn submit_with_hook(
    source: &Opened,
    map: &ManagedMap,
    audit: &super::asset_copy_audit::Audit,
    before_commit: impl FnOnce() -> R<()>,
) -> R<(Review, crate::glb::Scene)> {
    source.check_approved_current()?;
    let (replacement, origin) = audit.texture_return(source, map)?;
    let candidate = replaced_glb(source, map, replacement)?;
    let scene = crate::glb::parse_staged_bytes(
        format!("{} · texture edit.glb", map.request.material).into(),
        candidate,
    )?;
    before_commit()?;
    let review =
        source.stage_texture_edit(&scene.bytes, origin, || audit.check_texture_package(source))?;
    Ok((review, scene))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{Catalog, Kind},
        production::audit_asset_copy_texture,
        workbench::managed_maps,
        workbench_asset::Request,
        workspace::Slot,
    };
    use std::{path::PathBuf, sync::Barrier};

    #[test]
    fn exact_json_keeps_source_transform_and_accessor_decimal_tokens() {
        let bytes = br#"{"nodes":[-0.24299998581409454],"bounds":[0.029999999329447746,0.014999999664723873]}"#;
        let document: Value = serde_json::from_slice(bytes).unwrap();
        let reread = serde_json::to_string(&document).unwrap();
        for token in [
            "-0.24299998581409454",
            "0.029999999329447746",
            "0.014999999664723873",
        ] {
            assert!(reread.contains(token));
        }
    }

    #[ignore = "requires previously created working-copy fixtures and Blender 5.3"]
    #[test]
    fn real_asset_texture_candidate_preserves_all_other_bin_and_rejects_stale_or_shared_maps() {
        let fixtures = PathBuf::from(std::env::var_os("AETHERFLOW_QA_ASSET_COPY_AUDIT").unwrap());
        let bytes = fs::read(fixtures.join("good/source.glb")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(temp.path().join("app"));
        let project = lib.create("Texture Candidate QA").unwrap();
        let (catalog, old) = Catalog::default()
            .add(&project.root, "Lantern.glb", Kind::Prop, &bytes)
            .unwrap();
        let first = catalog.entries[0].id.clone();
        let (catalog, duplicate) = catalog
            .add(&project.root, "Different card.glb", Kind::Prop, &bytes)
            .unwrap();
        let second = catalog.entries[1].id.clone();
        let sha = old.current.as_ref().unwrap().id().to_owned();
        let catalog = catalog.approve(&project.root, &first, &sha).unwrap();
        let _catalog = catalog
            .approve(
                &project.root,
                &second,
                duplicate.current.as_ref().unwrap().id(),
            )
            .unwrap();
        let want = |asset: String| Request {
            root: project.root.clone(),
            asset,
            slot: Slot::Current,
            digest: sha.clone(),
        };
        let live = want(first.clone()).open().unwrap().0;
        let wrong = want(second).open().unwrap().0;
        let folder = live.request.folder();
        let unrelated_catalog = fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap();
        let file_before = fs::read(folder.join("review.json")).unwrap();
        let options = managed_maps(&live).unwrap();
        let normal = options
            .iter()
            .find(|m| m.request.channel == MapRole::Normal)
            .unwrap();
        let base = options
            .iter()
            .find(|m| {
                m.request.channel == MapRole::BaseColor && m.material_index == normal.material_index
            })
            .unwrap();
        let pkg = temp.path().join("working");
        fs::create_dir(&pkg).unwrap();
        for f in [
            "source.glb",
            "baseline.blend",
            "working.blend",
            "verification.json",
        ] {
            fs::copy(fixtures.join("good").join(f), pkg.join(f)).unwrap();
        }
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(fixtures.join("good/manifest.json")).unwrap())
                .unwrap();
        manifest["projectId"] = project.info.id.clone().into();
        manifest["assetId"] = first.clone().into();
        fs::write(
            pkg.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let audit = audit_asset_copy_texture(&live, normal, &pkg).unwrap();
        assert!(submit_texture_candidate(&live, base, &audit).is_err());
        assert!(submit_texture_candidate(&wrong, normal, &audit).is_err());
        assert_eq!(fs::read(folder.join("review.json")).unwrap(), file_before);
        assert!(
            Review::open(&wrong.request.folder())
                .unwrap()
                .candidate
                .is_none()
        );
        let source_bytes = Glb::from_slice(&bytes).unwrap();
        let mut shared: Value = serde_json::from_slice(&source_bytes.json).unwrap();
        let alias = shared["materials"][0]["normalTexture"].clone();
        shared["materials"][0]["occlusionTexture"] = alias;
        let shared = gltf::Gltf::from_slice(&serde_json::to_vec(&shared).unwrap()).unwrap();
        assert!(one_image_binding(&shared, normal).is_err());

        let working = fs::read(pkg.join("working.blend")).unwrap();
        let stale = submit_with_hook(&live, normal, &audit, || {
            fs::copy(
                fixtures.join("bad-alpha/working.blend"),
                pkg.join("working.blend"),
            )
            .map_err(err)?;
            Ok(())
        });
        assert!(stale.is_err());
        assert_eq!(fs::read(folder.join("review.json")).unwrap(), file_before);
        fs::write(pkg.join("working.blend"), &working).unwrap();
        let seen = Barrier::new(2);
        let (review, scene) = std::thread::scope(|s| {
            let competing = || {
                seen.wait();
                submit_texture_candidate(&live, normal, &audit)
            };
            let a = s.spawn(competing);
            let b = s.spawn(competing);
            match (a.join().unwrap(), b.join().unwrap()) {
                (Ok(result), Err(_)) | (Err(_), Ok(result)) => result,
                _ => panic!("Only one concurrent submit may publish."),
            }
        });
        let candidate = review.candidate.unwrap();
        let proof = candidate.texture_edit.as_ref().unwrap();
        assert_eq!(proof.baseline_sha256, sha);
        assert_eq!(proof.changed_pixels, 1);
        assert_eq!(proof.working_blend_sha256, digest(&working));
        assert_eq!(
            proof.edited_image_sha256,
            digest(&fs::read(fixtures.join("good.png")).unwrap())
        );
        assert_eq!(scene.triangles, 1748);
        let compare = Request {
            slot: Slot::Candidate,
            digest: candidate.id().into(),
            ..want(first.clone())
        }
        .open()
        .unwrap()
        .0;
        let old_bin = source_bytes.bin.as_deref().unwrap();
        let candidate_doc = Glb::from_slice(&scene.bytes).unwrap();
        assert!(candidate_doc.bin.as_deref().unwrap().starts_with(old_bin));
        let next = managed_maps(&compare).unwrap();
        for row in &options {
            let new = next
                .iter()
                .find(|m| {
                    m.material_index == row.material_index
                        && m.request.channel == row.request.channel
                })
                .unwrap();
            assert_eq!(new.tex_coord, row.tex_coord);
            assert_eq!(new.image_index, row.image_index);
            if row == normal {
                assert_eq!(new.request.payload_sha256, proof.edited_image_sha256);
                assert_eq!(
                    new.preview(&compare).unwrap().pixels.get_pixel(1, 2).0,
                    [135, 142, 250, 255]
                );
            } else {
                assert_eq!(new.request.payload_sha256, row.request.payload_sha256);
                assert_eq!(
                    new.preview(&compare).unwrap().pixels,
                    row.preview(&live).unwrap().pixels
                );
            }
        }
        assert_eq!(
            fs::read(old.current.as_ref().unwrap().path(&folder)).unwrap(),
            bytes
        );
        assert_eq!(
            fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap(),
            unrelated_catalog
        );
        assert!(submit_texture_candidate(&live, normal, &audit).is_err());
        assert_eq!(
            Review::open(&folder).unwrap().candidate.as_ref().unwrap(),
            &candidate
        );

        let snapshot = lib.backup(&project, None).unwrap();
        let portable = temp.path().join("relocated-backup");
        fs::rename(snapshot, &portable).unwrap();
        let restored = lib.restore(&portable).unwrap();
        assert_eq!(
            Review::open(&restored.root.join("assets").join(first))
                .unwrap()
                .candidate
                .unwrap(),
            candidate
        );
        // The other supported channel follows the same narrow submission path.
        Review::open(&folder).unwrap().keep(&folder).unwrap();
        fs::copy(
            fixtures.join("good-base/working.blend"),
            pkg.join("working.blend"),
        )
        .unwrap();
        let base_proof = audit_asset_copy_texture(&live, base, &pkg).unwrap();
        let (base_review, _) = submit_texture_candidate(&live, base, &base_proof).unwrap();
        let base_candidate = base_review.candidate.unwrap();
        let base_record = base_candidate.texture_edit.as_ref().unwrap();
        assert_eq!(base_record.channel, MapRole::BaseColor);
        assert_eq!(
            base_record.edited_image_sha256,
            digest(&fs::read(fixtures.join("good-base.png")).unwrap())
        );
        assert_eq!(base_record.baseline_sha256, sha);
        assert_eq!(
            fs::read(old.current.as_ref().unwrap().path(&folder)).unwrap(),
            bytes
        );
        assert_eq!(
            fs::read(project.root.join(crate::assets_catalog::INDEX)).unwrap(),
            unrelated_catalog
        );
    }
}
