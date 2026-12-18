//! Inspect the active Texture repair master through the ordinary local
//! Workbench preflight, but keep exact Character ownership and custody first.
use super::{rig::RigMcpScope, *};
use crate::workbench;

/// A checked, read-only Workbench result; no approved or pending model changes.
pub(crate) struct CharacterInspection {
    pub(crate) inspection: workbench::Inspection,
    pub(crate) scene: glb::Scene,
    pub(crate) source: PathBuf,
}

pub(crate) fn inspect_character_workbench(
    root: &Path,
    project: &str,
    character: &str,
    revision: u64,
    artifact: &str,
) -> R<CharacterInspection> {
    let scope = RigMcpScope::new(root, project, character, revision)?;
    let (references, route) = scope.load()?;
    if route.character_workbench_source_id() != Some(artifact)
        || route.pending_character_correction().is_some()
    {
        return Err("Open the exact active Texture repair master with no pending correction.".into());
    }
    // Check the original return and every accepted restoration ancestor.
    let (_, reads) = crate::projects::capture_project_reads(root, || {
        super::character_workbench_context(root, project, character, revision, artifact)
    })?;
    let (model, _) = route.texture_base().ok_or("Missing Workbench source.")?;
    let work = tempfile::Builder::new()
        .prefix("aetherflow-character-inspection-")
        .tempdir().map_err(err)?;
    let pinned = work.path().join("selected.blend");
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&pinned).map_err(err)?;
    let before = scope.verify(model, &mut file, "selected Texture repair BLEND")?;
    file.sync_all().map_err(err)?;
    drop(file);
    let (inspection, scene) = workbench::inspect(&pinned)?;
    if inspection.source_format != "blend" || inspection.source_sha256 != artifact {
        return Err("The local viewer did not inspect the exact selected Character BLEND.".into());
    }
    reads.recheck(root).map_err(|_| "Character Workbench evidence changed during local inspection.")?;
    scope.recheck(&references, &route, &[(model, before)])?;
    // Don't expose the Workbench's short-lived interior copy to later clicks.
    let source = root.join(model.path(&Path::new("characters").join(character)));
    Ok(CharacterInspection { inspection, scene, source })
}
