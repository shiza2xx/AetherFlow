//! Optional static interchange. The approved rigged GLB remains unchanged.
use super::{groups::*, polish::{polish_request_observed}, *};
use serde_json::json;

const SCRIPT: &str = "stage16_obj.py";

impl Route {
    pub fn export_final_obj(&self, dir: &Path, destination: &Path) -> R<PathBuf> {
        self.export_final_obj_observed(dir, destination, None)
    }

    pub(crate) fn export_final_obj_observed(
        &self, dir: &Path, destination: &Path,
        spawned: Option<&mut dyn FnMut() -> R<()>>,
    ) -> R<PathBuf> {
        self.export_final_obj_controlled(dir,destination,spawned,None)
    }

    pub(crate) fn export_final_obj_controlled(
        &self, dir:&Path, destination:&Path,
        spawned:Option<&mut dyn FnMut()->R<()>>,
        control:Option<&super::blender_job_control::ExportControl>,
    )->R<PathBuf>{
        if let Some(control)=control{control.check()?;}
        if self.completed != 16 {
            return Err("Approve Stage 16 before exporting OBJ.".into());
        }
        let target = dir_for_export(destination)?;
        if target.starts_with(dir.canonicalize().map_err(err)?) {
            return Err("Choose a destination outside the character folder.".into());
        }
        let _lock = self.guard(dir)?;
        self.verify_final(dir)?;
        let c = self
            .final_candidate()
            .ok_or("Missing verified final GLB.")?;
        let temp = tempfile::Builder::new()
            .prefix("aetherflow-final-obj-")
            .tempdir()
            .map_err(err)?;
        let work = temp.path().canonicalize().map_err(err)?;
        blender_version(&work)?;
        fs::write(work.join(SCRIPT), include_str!("stage16_obj.py")).map_err(err)?;
        let input = work.join("approved.glb");
        copy_checked(&c.glb.path(dir), &input, &c.glb)?;

        let staged = work.join("model");
        fs::create_dir(&staged).map_err(err)?;
        let mut req = json!({"input":input,"bundle":staged,"inputHash":c.glb.sha256});
        let generated = polish_request_observed(&work, SCRIPT, "generate-final-obj", &req, spawned, control)?;
        let output_hash = text(&generated, "outputHash")?;
        if !valid_digest(output_hash) {
            return Err("Missing staged OBJ digest.".into());
        }
        req["outputHash"] = generated["outputHash"].clone();
        let proof = polish_request_observed(&work, SCRIPT, "verify-final-obj", &req, None, control)?;
        let files = proof["files"]
            .as_object()
            .ok_or("Missing verified OBJ files.")?;
        if proof["profile"] != "static-ancillary"
            || proof["inputHash"] != c.glb.sha256
            || proof["blenderReimported"] != true
            || proof["triangles"] != c.triangles
            || proof["normalCorners"] != c.triangles.saturating_mul(3)
            || files.len() > 256
            || files.get("character.obj").and_then(|v| v.as_str()) != Some(output_hash)
            || !files.contains_key("character.mtl")
            || fs::read_dir(&staged).map_err(err)?.count() != files.len()
        {
            return Err(
                "Independent Blender reimport did not verify the static OBJ package.".into(),
            );
        }
        let stage = tempfile::Builder::new()
            .prefix(".Character-OBJ-")
            .tempdir_in(&target)
            .map_err(err)?;
        let bundle = stage.path();
        let mut manifest = vec![];
        for (name, expected) in files {
            let hash = expected
                .as_str()
                .filter(|h| valid_digest(h))
                .ok_or("Invalid OBJ file digest.")?;
            if !matches!(name.as_str(), "character.obj" | "character.mtl")
                && name != &format!("tex-{hash}.png")
                && name != &format!("tex-{hash}.jpg")
            {
                return Err("OBJ package contains an unexpected filename.".into());
            }
            let (f, len) = crate::projects::checked_file(&staged, Path::new(name))?;
            if len == 0 || len > MAX_MODEL {
                return Err("Verified OBJ package contains a file of invalid size.".into());
            }
            let mut out = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(bundle.join(name))
                .map_err(err)?;
            if crate::projects::stream(f, &mut out, len)? != (len, hash.to_owned()) {
                return Err("Verified OBJ package bytes changed before delivery.".into());
            }
            out.sync_all().map_err(err)?;
            drop(out);
            let (f, copied) = crate::projects::checked_file(bundle, Path::new(name))?;
            if copied != len || crate::projects::stream(f, io::sink(), len)?.1 != hash {
                return Err("OBJ package failed destination read-back.".into());
            }
            manifest.push(json!({"path":name,"bytes":len,"sha256":hash}));
        }
        write_json(&bundle.join("obj-verification.json"), &proof)?;
        write_json(
            &bundle.join("manifest.json"),
            &json!({
                "format":1,"profile":"static-ancillary","model":"character.obj","materials":"character.mtl",
                "approvedGlbSha256":c.glb.sha256,"includedRig":false,"includedClips":false,"files":manifest
            }),
        )?;
        self.verify_final(dir)?;
        if dir_for_export(&target)? != target {
            return Err("OBJ destination changed before publication.".into());
        }
        if let Some(control)=control{control.begin_publish()?;}
        crate::asset_layout::publish_package(stage, &target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_obj_before_final_approval() {
        let d = tempfile::tempdir().unwrap();
        assert!(
            Route::default()
                .export_final_obj(d.path(), d.path())
                .unwrap_err()
                .contains("Approve Stage 16")
        );
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "requires local Blender 5.3 and a completed Stage 16 native fixture"]
    fn real_final_obj_reopens_mesh_and_maps_without_changing_project() {
        let root = PathBuf::from(std::env::var_os("AETHERFLOW_QA_FINAL_OBJ_ROOT").unwrap());
        let target = tempfile::tempdir().unwrap();
        let route = Route::open(&root).unwrap();
        let record = fs::read(root.join(INDEX)).unwrap();
        let c = route.final_candidate().unwrap();
        let result = route.export_final_obj(&root, target.path()).unwrap();
        let proof = json_read(&result.join("obj-verification.json"), 2 * 1024 * 1024).unwrap();
        let manifest = json_read(&result.join("manifest.json"), 2 * 1024 * 1024).unwrap();
        assert_eq!(proof["triangles"], c.triangles);
        assert!(proof["uvCorners"].as_u64().unwrap() > 0);
        assert!(
            proof["files"]
                .as_object()
                .unwrap()
                .keys()
                .any(|name| name.starts_with("tex-"))
        );
        assert_eq!(manifest["approvedGlbSha256"], c.glb.sha256);
        assert_eq!(manifest["includedRig"], false);
        assert_eq!(manifest["includedClips"], false);
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), record);
        route.verify_final(&root).unwrap();
    }
}
