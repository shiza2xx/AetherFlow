// Compile-time closure for the original guided Source stage only.
#![allow(clippy::type_complexity)]

pub(super) const SOURCE_SKILLS: &[(&str, &[(&str, &[u8])])] = &[
    ("aetherflow-reference-planning", &[
        ("SKILL.md", include_bytes!("../../../../app/docs/skills/aetherflow-reference-planning/SKILL.md")),
    ]),
    ("aetherflow-character-pipeline", &[
        ("PACKAGE.json", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/PACKAGE.json")),
        ("SKILL.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/SKILL.md")),
        ("references/agent-defined-groups.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/agent-defined-groups.md")),
        ("references/guided-workflow.md", include_bytes!("guided-workflow-rust.md")),
        ("references/model-craft/README.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/README.md")),
        ("references/model-craft/accessory-materials.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/accessory-materials.md")),
        ("references/model-craft/adjustment-methods.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/adjustment-methods.md")),
        ("references/model-craft/ai-instructions.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/ai-instructions.md")),
        ("references/model-craft/diagram-index.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/diagram-index.md")),
        ("references/model-craft/expression-adjustment.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/expression-adjustment.md")),
        ("references/model-craft/eye-modeling.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/eye-modeling.md")),
        ("references/model-craft/hair-workflow.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/hair-workflow.md")),
        ("references/model-craft/hand-shape.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/hand-shape.md")),
        ("references/model-craft/historical-design.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/historical-design.md")),
        ("references/model-craft/input-materials.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/input-materials.md")),
        ("references/model-craft/knee-edge-placement.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/knee-edge-placement.md")),
        ("references/model-craft/mesh-weight.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/mesh-weight.md")),
        ("references/model-craft/model-tools.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/model-tools.md")),
        ("references/model-craft/mouth-shapes.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/mouth-shapes.md")),
        ("references/model-craft/multiangle-threeview.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/multiangle-threeview.md")),
        ("references/model-craft/personal-preservation-methods.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/personal-preservation-methods.md")),
        ("references/model-craft/process-index.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/process-index.md")),
        ("references/model-craft/quality-goals.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/quality-goals.md")),
        ("references/model-craft/reference-aware-prompts.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/reference-aware-prompts.md")),
        ("references/model-craft/secondary-motion.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/secondary-motion.md")),
        ("references/model-craft/shader-setup.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/shader-setup.md")),
        ("references/model-craft/skirt-hidden-modeling.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/skirt-hidden-modeling.md")),
        ("references/model-craft/trial-and-error.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/trial-and-error.md")),
        ("references/model-craft/visual-handoff.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/visual-handoff.md")),
        ("references/model-craft/wing-feather-terms.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/wing-feather-terms.md")),
        ("references/model-craft/wing-workflow.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/references/model-craft/wing-workflow.md")),
        ("scripts/audit_scene.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/audit_scene.py")),
        ("scripts/convert_preview.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/convert_preview.py")),
        ("scripts/export_candidate.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_candidate.py")),
        ("scripts/export_selection.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_selection.py")),
        ("scripts/export_validation.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/export_validation.py")),
        ("scripts/fingerprint_scene.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/fingerprint_scene.py")),
        ("scripts/fit_head.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/fit_head.py")),
        ("scripts/gltf_weight_export.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/gltf_weight_export.py")),
        ("scripts/group_contract.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/group_contract.py")),
        ("scripts/guided_surface_tools.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/guided_surface_tools.py")),
        ("scripts/inspect_rig_bindings.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/inspect_rig_bindings.py")),
        ("scripts/join_assembly.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/join_assembly.py")),
        ("scripts/limit_weights_local.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/limit_weights_local.py")),
        ("scripts/mesh_quality_tools.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/mesh_quality_tools.py")),
        ("scripts/preservation_fingerprint.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/preservation_fingerprint.py")),
        ("scripts/registered_dependency.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/registered_dependency.py")),
        ("scripts/repair_normal_mask.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/repair_normal_mask.py")),
        ("scripts/repair_pbr_mask.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/repair_pbr_mask.py")),
        ("scripts/run_blender.ps1", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/run_blender.ps1")),
        ("scripts/texture_source_memory.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/texture_source_memory.py")),
        ("scripts/transfer_weights_barycentric.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/transfer_weights_barycentric.py")),
        ("scripts/transform_assembly.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/transform_assembly.py")),
        ("scripts/uv_surface_tools.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/uv_surface_tools.py")),
        ("scripts/validate_workflow.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/validate_workflow.py")),
        ("scripts/verify_editable_package.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/verify_editable_package.py")),
        ("scripts/workbench_audit.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-pipeline/scripts/workbench_audit.py")),
    ]),
];

pub(super) const COLOR_SKILL: (&str, &[(&str, &[u8])]) = ("aetherflow-character-parts", &[
    ("PACKAGE.json", include_bytes!("../../../../app/docs/skills/aetherflow-character-parts/PACKAGE.json")),
    ("SKILL.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-parts/SKILL.md")),
    ("references/image-contract.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-parts/references/image-contract.md")),
    ("references/texture-reference-images.md", include_bytes!("../../../../app/docs/skills/aetherflow-character-parts/references/texture-reference-images.md")),
    ("scripts/validate_reference_manifest.mjs", include_bytes!("../../../../app/docs/skills/aetherflow-character-parts/scripts/validate_reference_manifest.mjs")),
    ("scripts/validate_reference_manifest.py", include_bytes!("../../../../app/docs/skills/aetherflow-character-parts/scripts/validate_reference_manifest.py")),
]);

#[cfg(test)]
mod tests {
    use super::SOURCE_SKILLS;

    #[test]
    fn native_pipeline_skill_describes_exact_texture_reference_intake() {
        let (_, files) = SOURCE_SKILLS.iter()
            .find(|(id, _)| *id == "aetherflow-character-pipeline").unwrap();
        let (_, bytes) = files.iter()
            .find(|(name, _)| *name == "references/guided-workflow.md").unwrap();
        let guide = std::str::from_utf8(bytes).unwrap();
        assert!(guide.contains("guided_texture_reference_image_stage"));
        assert!(guide.contains("guided_texture_reference_batch_stage"));
        assert!(guide.contains("status: pending-review"));
        assert!(guide.contains("A mismatched member rejects the entire batch"));
        assert!(guide.contains("guided_texture_reference_history_list"));
        assert!(guide.contains("guided_correction_submit"));
        assert!(guide.contains("request to save prompt text alone never authorizes"));
        assert!(!guide.contains("guided_output_submit"));
        assert!(!guide.contains("submission.selected"));
    }
}
