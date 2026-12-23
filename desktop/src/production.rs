//! Native portions of the guided workflow. Legacy stage keys remain stable;
//! unsupported steps are never marked complete merely because a file was picked.
use crate::{characters::valid_digest, glb};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) mod asset_foliage;
pub(crate) mod production_session;
pub(crate) mod character_reference_plan;
mod view_pairing;
#[cfg(test)]
pub(crate) use view_pairing::{appearance_history_fixture, character_mesh_inbox_fixture, empty_view_replay_fixture};
mod head_hair;
pub(crate) use head_hair::HeadHairMode;
pub(crate) use view_pairing::{DepthPairState, DepthPreview, DepthViewKey};

fn decode_image(bytes: &[u8]) -> R<(&'static str, image::DynamicImage)> {
    let format = image::guess_format(bytes).map_err(err)?;
    let ext = match format {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::WebP => "webp",
        _ => return Err("Choose PNG, JPEG or WebP.".into()),
    };
    let mut reader = image::ImageReader::with_format(io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(err)?;
    Ok((ext, decoded))
}

pub(crate) const MAX_AI_DEPTH_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const MAX_AI_DEPTH_AXIS: u32 = 4096;

/// Exact technical contract shared by Electron's asset and guided-image
/// validation. The older thumbnail check below is only a visual heuristic.
pub(crate) fn decode_ai_depth_png(bytes: &[u8]) -> R<image::RgbaImage> {
    if bytes.len() < 45
        || bytes.len() as u64 > MAX_AI_DEPTH_BYTES
        || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")
        || !bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
    {
        return Err("Depth maps must be complete PNG images up to 8 MiB.".into());
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    if !(1..=MAX_AI_DEPTH_AXIS).contains(&width) || !(1..=MAX_AI_DEPTH_AXIS).contains(&height) {
        return Err("Depth-map dimensions must not exceed 4096 pixels per side.".into());
    }
    let (_, decoded) = decode_image(bytes)?;
    let pixels = decoded.into_rgba8();
    if pixels.dimensions() != (width, height) {
        return Err("Depth-map PNG dimensions are inconsistent.".into());
    }
    let count = u64::from(width) * u64::from(height);
    let (mut sum, mut foreground_sum, mut foreground, mut outliers) = (0u64, 0u64, 0u64, 0u64);
    for (x, y, image::Rgba([r, g, b, a])) in pixels.enumerate_pixels() {
        let peak = *r.max(g).max(b);
        let spread = u64::from(peak - *r.min(g).min(b));
        if *a < 250 {
            return Err("Depth-map content and background must be opaque.".into());
        }
        if (x == 0 || y == 0 || x + 1 == width || y + 1 == height) && peak > 8 {
            return Err(
                "Depth-map borders and corners must be near-black (each channel at most 8).".into(),
            );
        }
        if spread > 16 {
            return Err("Depth-map tint exceeds the maximum neutral RGB tolerance.".into());
        }
        sum += spread;
        outliers += u64::from(spread > 4);
        if peak > 8 {
            foreground += 1;
            foreground_sum += spread;
        }
    }
    if foreground == 0 {
        return Err("Depth map is empty: add visible grayscale foreground.".into());
    }
    if sum > 2 * count || foreground_sum > 2 * foreground || 1000 * outliers > count {
        return Err(
            "Depth-map tint exceeds the neutral RGB tolerance (mean 2, at most 0.1% above 4)."
                .into(),
        );
    }
    Ok(pixels)
}

fn validate_depth_pixels(decoded: &image::DynamicImage) -> R<()> {
    let sample = decoded.thumbnail(128, 128).into_rgba8();
    let (mut seen, mut chromatic, mut light, mut dark) = (0usize, 0usize, 0u8, 255u8);
    for image::Rgba([r, g, b, a]) in sample.pixels().copied() {
        if a < 32 {
            continue;
        }
        seen += 1;
        chromatic += usize::from(r.max(g).max(b) - r.min(g).min(b) > 4);
        light = light.max(r);
        dark = dark.min(r);
    }
    if seen == 0 || light - dark < 8 || chromatic.saturating_mul(100) > seen {
        return Err("Depth input must be a non-flat grayscale image. Check orientation and depth in Review images.".into());
    }
    Ok(())
}

pub const INDEX: &str = "production.json";
pub const FILES: &str = "production-files";
pub const IMPLEMENTED: usize = 16;
mod asset_copy_audit;
mod asset_geometry_candidate;
pub(crate) use asset_geometry_candidate::submit_geometry_candidate;
mod asset_delivery;
mod asset_scene;
pub(crate) use asset_delivery::{MAX_DELIVERY_FBX, MasterExportFormat, export_delivery_master};
mod asset_shared_guide;
pub(crate) use asset_shared_guide::render_guide;
pub(crate) use asset_shared_inspection::verify_orthographic_png;
mod asset_shared_inspection;
mod asset_shared_inventory;
mod asset_shared_material;
mod asset_shared_partition;
mod asset_shared_verify;
mod asset_shared_worker;
pub(crate) use asset_scene::{
    AssemblyCounts, AssemblyEvidence, AssemblyInput, AssemblyPlacement, AssemblyTransform,
    SCENE_BLEND, SCENE_GLB, assembly_input_budget, assembly_placed_budget, assembly_source_profile,
    run_asset_assembly,
};
pub(crate) use asset_shared_inspection::{
    InspectionImage, inspect_shared_model, inspection_ids_valid, inspection_image_name,
    verify_inspection_png,
};
pub(crate) use asset_shared_inventory::{
    Inventory, MAX_COMPONENTS as MAX_SHARED_COMPONENTS, MAX_FACES as MAX_SHARED_INVENTORY_FACES,
    component_id_valid, inventory_shared_model,
};
pub(crate) use asset_shared_material::{MaterialAudit, MaterialSummary, verify_material_return};
pub(crate) use asset_shared_partition::{
    FaceAssignment, MAX_PARTITION_FACES, MAX_PARTITION_ROW_FACES, MAX_PARTITION_ROWS,
    MAX_PARTITION_TARGETS, PartitionEvidence, PartitionFormat, PartitionPlan,
    exact_partition_files, partition_shared_model,
};
pub(crate) use asset_shared_verify::MaterialBaseline;
pub(crate) use asset_shared_verify::{MAX_INVENTORY_BYTES, SharedModelAudit, verify_shared_model};
mod asset_texture_candidate;
pub(crate) use asset_texture_candidate::{submit_texture_candidate,replace_verified_glb_texture};
mod asset_fbx;
mod asset_working_copy;
pub(crate) use asset_copy_audit::{
    PackedTextureScope, audit_packed_texture_files,
    Audit as AssetCopyTextureAudit, GeometryAudit, audit_asset_copy_geometry,
    audit_asset_copy_texture,
};
pub(crate) use asset_fbx::export_asset_fbx;
pub(crate) use asset_working_copy::{export_asset_working_copy, verified_baseline as verify_managed_material_baseline};
mod assembly;
pub(crate) use assembly::HeadFitMcpRequest;
pub(crate) use assembly::{
    AssemblyReview, HeadFitPreview, ReturnHistory, ReturnReview, accept_texture_return,
    accept_textured_assembly, open_head_fit_draft, preview_return_history, preview_texture_return,
    prepare_head_fit, preview_textured_assembly, reject_texture_return, restore_return_history, save_head_fit,
};
mod final_export;
mod uv_mask;
mod surface_capture;
pub(crate) use surface_capture::{
    SurfaceRequest, SurfaceRestoreRequest, allowed_restore_payload, allowed_surface_payload,
    backup_restores, backup_surfaces, restore_surface, save_surface,
};
pub(crate) use uv_mask::{UvMaskRequest, allowed_mask_payload, backup_uv_masks, save_uv_mask};
pub(crate) use final_export::{FINAL_DELIVERY_INDEX, FinalDelivery, final_deliveries, final_delivery_backup};
pub(crate) use final_export::{PrepareFinalRequest, ReauditFinalRequest, prepare_final_candidate, reaudit_final_candidate};
pub(crate) mod blender_jobs;
pub(crate) mod early_handoff_directory;
pub(crate) mod stage_artifact_read;
pub(crate) mod blender_job_control;
mod final_fbx;
mod final_obj;
mod local_blender_editor;
pub(crate) use local_blender_editor::Editor as LocalWorkingEditor;
mod module_workbench;
pub(crate) use module_workbench::{
    MODULE_NOTE_BYTES, ModuleEditor, ModulePositionProof, ModuleWorkBinding, ModuleWorkDestination,
    ModuleWorkTarget, ModuleWorkingCopy, audit_module_working_copy, module_work_note,
    module_work_targets, select_managed_module_working_copy, select_module_working_copy, stage_module_working_copy,
};
mod polish;
pub(crate) use polish::{AuditTextureKeepMcp, ReauditSavedTextureMcp, audit_texture_keep_mcp, reaudit_saved_texture_mcp};
mod static_copy_kernel;
pub(crate) mod character_part_transform;
pub(crate) mod static_join;
pub(crate) mod rigged_join;
mod character_workbench_brief;
mod character_workbench_inspection;
pub(crate) mod character_texture_package;
pub(crate) mod character_brush_book;
pub(crate) mod prepared_character_request;
pub(crate) mod registered_masked_request;
mod masked_return;
pub(crate) use character_workbench_inspection::{CharacterInspection, inspect_character_workbench};
pub(crate) use character_workbench_brief::{Prepare as PrepareCharacterWorkbenchBrief,prepare_character_workbench_request,save_character_inspection_request};
#[cfg(test)]
pub(crate) use polish::TestEditorRequest;
pub(crate) use polish::{
    ManagedEditor, ManagedEditorKey, managed_working_sha, ReauditScopedWorkbenchMcp, reaudit_scoped_workbench,
    BeginCharacterCorrection, CharacterCorrectionReview, CharacterWorkingCopy, EditorOpen,
    MaterialEvidenceRequest, PreviewRetryRequest, PreviewStatusRequest, SubmitCharacterWorkbench,
    ReauditWorkbenchMcp, reaudit_saved_workbench_mcp,
    begin_character_correction, character_workbench_context, read_material_evidence,
    read_preview_status, retry_saved_rig_preview, submit_character_workbench,
};
mod rig;
pub(crate) use rig::{
    AuditReceiveRigMcp, PrepareRigHandoffMcp, StageRigReturnMcp, ExportSavedHandoff, export_saved_rig_handoff, prepare_manual_rig_archive, prepare_local_rig_handoff, audit_receive_rig_mcp, audit_rig_return, file_rig_return, restore_rig_return, stage_rig_return_mcp, verify_saved_handoff,
    verify_saved_return,
};
mod mesh_fbx;
pub(crate) use mesh_fbx::{FbxSourceSnapshot, STATIC_FBX_BYTES};
mod mesh_gltf;
pub(crate) use mesh_gltf::{AssetGltfSnapshot, valid_asset_gltf_originals};
#[cfg(test)]
pub(crate) use mesh_gltf::minimal_gltf_bundle;
mod mesh_history;
pub(crate) use mesh_history::{
    MeshHistory, list_guided_mesh_candidates, reject_mesh_revision, restore_guided_mesh_candidate,
    restore_mesh_revision,
};
mod manual_view_prompts;
#[cfg(test)]
pub(crate) use manual_view_prompts::{empty_texture_batch_fixture, empty_texture_prompt_fixture, texture_handoff_fixture, textured_triangle};
mod texture_correction;
pub(crate) use texture_correction::{TextureCorrectionRequest,stage_texture_correction};
mod view_history;
pub(crate) use view_history::{appearance_view_history_mcp, texture_reference_history_mcp};
pub(crate) use manual_view_prompts::{
    CheckedCopyDirectory, ColorCorrectionProof, ColorCorrectionTarget, CorrectionIntent, MAX_CORRECTION_NOTE,
    LocalReferenceFiles, MAX_PROMPT, TextureCopyDestination, TextureCopyTarget, ViewPromptEdit,
    ViewPromptScope, VisibleViewPrompt, VisibleViewPrompts, manual_view_prompt_context, publish_reference_folder,
    publish_reference_folder_checked, save_manual_view_prompts, has_depth_prompt_parent,
};
mod mesh_obj;
pub(crate) use mesh_obj::{ObjSourceCheck, ObjSourceSnapshot, valid_obj_originals};
mod mesh_pair_return;
mod mesh_zip_return;
pub(crate) use mesh_pair_return::{MESH_PAIR_BYTES, stage_mesh_pair};
mod mesh_slot_return;
pub(crate) use mesh_slot_return::{
    inbox_model_path, mesh_path as inbox_glb_path, mesh_slot_options, stage_mesh_slot,
};
pub(crate) use mesh_zip_return::{
    ASSET_ZIP_BYTES, AssetZipCheck, AssetZipSnapshot, asset_zip_model_format,
    asset_zip_obj_original,
};
pub(crate) use mesh_zip_return::{UserMeshZip, list_mesh_zip, open_user_mesh_zip, stage_mesh_zip};
mod staged_return;
mod view_return;
pub(crate) use view_return::{
    ColorRevisionRequest, VIEW_BATCH_BYTES, VIEW_BATCH_ITEMS, pending_color_revision_targets,
    pending_depth_revision_targets, revise_pending_depth, DepthRevisionRequest,
    revise_pending_color, stage_color_view, stage_texture_reference_batch, stage_texture_reference_image, stage_views,
};
mod local_weight_edit;
mod weight_transfer_worker;
mod weights;
pub(crate) use local_weight_edit::Request as WeightRepairMcp;
pub(crate) use weights::prepare_local_weight_edit;
pub(crate) use weight_transfer_worker::contract::Request as WeightTransferMcp;
pub(crate) use weights::{WeightPrepareMcp, WeightReauditMcp, prepare_weight_candidate, prepare_weight_transfer, reaudit_weight_candidate};
pub use assembly::FitTransform;
mod groups;
pub(crate) use groups::{CharacterSurfaceRun, run_character_surface, GroupPreview, preview_group_model};
pub(crate) use groups::{
    ComponentList, HandoffInspection, HandoffPreparation, TextureReturnBatch, TextureReturnStaging, inspect_handoff,
    TextureArchivePreparation, TextureDeliveryBatch, export_texture_group, export_texture_group_batch, prepare_texture_archive,
    list_components, prepare_handoff, stage_texture_return, stage_texture_return_batch, texture_return_staging,
};

pub const STEPS: [(&str, &str, &str); 16] = [
    ("source", "Source artwork", "You"),
    ("views", "Color and depth views", "Codex / manual input"),
    ("review-images", "Review generated images", "You"),
    ("generate-mesh", "Prepare mesh handoff", "Tripo Studio"),
    ("receive-mesh", "Receive head and body", "You"),
    (
        "segment-mesh",
        "Prepare segmentation handoff",
        "Tripo Studio",
    ),
    ("receive-segments", "Review segmented models", "You"),
    (
        "prepare-groups",
        "Prepare component groups",
        "Local Blender / manual assignment",
    ),
    (
        "texture-references",
        "Prepare texture references",
        "Manual color references",
    ),
    ("receive-materials", "Assembly and head fit", "You"),
    (
        "export-rig-source",
        "Export rig source baseline",
        "Local Blender",
    ),
    ("rig-manual", "Rig in Tripo Studio", "Tripo Studio"),
    ("receive-rig", "Review returned rig", "You"),
    (
        "texture-repair",
        "Repair textures",
        "Local Blender / manual PNG",
    ),
    (
        "weight-cleanup",
        "Clean weights",
        "Local Blender / manual review",
    ),
    ("finish", "Verify and export", "You"),
];

type R<T> = Result<T, String>;
const MAX_IMAGE: u64 = 32 * 1024 * 1024;
const MAX_MODEL: u64 = 384 * 1024 * 1024;
const MAX_INDEX: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Head,
    Body,
}
impl Part {
    fn key(self) -> &'static str {
        match self {
            Self::Head => "head",
            Self::Body => "body",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Face {
    Front,
    Back,
    Left,
    Right,
}
impl Face {
    fn key(self) -> &'static str {
        match self {
            Self::Front => "front",
            Self::Back => "back",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slot {
    View(Part, Face, bool),
    Mesh(Part, bool),
    Texture(u8, Face),
    Return(u8),
}
impl Slot {
    pub fn key(self) -> String {
        match self {
            Self::View(part, face, depth) => format!(
                "{}-{}-{}",
                if depth { "depth" } else { "reference" },
                part.key(),
                face.key()
            ),
            Self::Return(index) => format!("texture-return-{index}"),
            Self::Texture(index, face) => format!("texture-reference-{index}-{}", face.key()),
            Self::Mesh(part, seg) => {
                format!("{}-{}", if seg { "segmented" } else { "mesh" }, part.key())
            }
        }
    }
    pub fn phase(self) -> usize {
        match self {
            Self::View(..) => 1,
            Self::Mesh(_, false) => 4,
            Self::Mesh(_, true) => 6,
            Self::Texture(..) => 8,
            Self::Return(..) => 9,
        }
    }
    pub fn model(self) -> bool {
        matches!(self, Self::Mesh(..) | Self::Return(..))
    }
}
pub fn slots(phase: usize) -> Vec<Slot> {
    if phase == 1 || phase == 2 {
        [Part::Head, Part::Body]
            .into_iter()
            .flat_map(|p| {
                [Face::Front, Face::Back, Face::Left, Face::Right]
                    .into_iter()
                    .flat_map(move |f| [Slot::View(p, f, false), Slot::View(p, f, true)])
            })
            .collect()
    } else if matches!(phase, 4 | 6) {
        [Part::Head, Part::Body]
            .into_iter()
            .map(|p| Slot::Mesh(p, phase == 6))
            .collect()
    } else {
        Vec::new()
    }
}
pub(crate) fn early_handoff_slots(phase: usize) -> Option<Vec<Slot>> {
    match phase {
        3 => Some(slots(1)),
        5 => Some(slots(4)),
        _ => None,
    }
}
fn slot_for(key: &str) -> Option<Slot> {
    if let Some(raw) = key.strip_prefix("texture-return-") {
        let i = raw.parse::<u8>().ok()?;
        return (i < 48 && Slot::Return(i).key() == key).then_some(Slot::Return(i));
    }
    if let Some((index, face)) = key
        .strip_prefix("texture-reference-")
        .and_then(|s| s.split_once('-'))
    {
        let index = index.parse::<u8>().ok()?;
        let slot = Slot::Texture(
            index,
            match face {
                "front" => Face::Front,
                "back" => Face::Back,
                _ => return None,
            },
        );
        return (index < 48 && slot.key() == key).then_some(slot);
    }
    [1, 4, 6]
        .into_iter()
        .flat_map(slots)
        .find(|s| s.key() == key)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub sha256: String,
    pub original: String,
    pub extension: String,
    pub bytes: u64,
    pub triangles: Option<usize>,
}
impl Artifact {
    pub fn matches(&self, data: &[u8]) -> bool {
        data.len() as u64 == self.bytes && digest(data) == self.sha256
    }
    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(FILES)
            .join(format!("{}.{}", self.sha256, self.extension))
    }
    fn valid(&self, s: Slot) -> bool {
        valid_digest(&self.sha256)
            && !self.original.is_empty()
            && self.original.chars().count() <= 160
            && !self.original.chars().any(char::is_control)
            && self.bytes > 0
            && if s.model() {
                self.extension == "glb"
                    && self.bytes <= MAX_MODEL
                    && self.triangles.is_some_and(|n| n > 0)
            } else {
                matches!(self.extension.as_str(), "png" | "jpg" | "webp")
                    && self.bytes <= MAX_IMAGE
                    && self.triangles.is_none()
            }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Route {
    format: u8,
    pub revision: u64,
    pub completed: usize,
    pub items: BTreeMap<String, Vec<Artifact>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mesh_pair_receipt: Option<mesh_pair_return::Receipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view_batch_receipt: Option<mesh_pair_return::Receipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fbx_inputs: Vec<mesh_fbx::FbxInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    obj_inputs: Vec<mesh_obj::ObjInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gltf_inputs: Vec<mesh_gltf::GltfInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mesh_restores: Vec<mesh_history::RestoreRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mesh_rejections: Vec<mesh_history::RejectRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    texture_rejections: BTreeMap<String, BTreeMap<usize, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    texture_approvals: BTreeMap<String, view_history::TextureApproval>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    texture_corrections: BTreeMap<String, BTreeMap<usize, texture_correction::Correction>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    return_approvals: BTreeMap<String, assembly::ReturnBinding>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    return_rejections: BTreeMap<String, BTreeMap<usize, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    return_restores: BTreeMap<String, BTreeMap<usize, usize>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    manual_view_prompts: BTreeMap<String, Vec<manual_view_prompts::SavedViewPrompt>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    depth_parents: BTreeMap<String, BTreeMap<usize, view_pairing::DepthParent>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    depth_revision_notes: BTreeMap<String,BTreeMap<usize,String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    color_reconstruction_notes: BTreeMap<String,BTreeMap<usize,String>>,
    #[serde(default, skip_serializing_if = "character_reference_plan::PlanState::is_empty")]
    character_plan: character_reference_plan::PlanState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head_hair_mode: Option<HeadHairMode>,
    pub source: Vec<String>,
    floors: BTreeMap<String, usize>,
    #[serde(default)]
    groups: groups::GroupState,
    #[serde(default)]
    assembly: assembly::AssemblyState,
    #[serde(default)]
    rig: rig::RigState,
    #[serde(default)]
    polish: polish::PolishState,
    #[serde(default)]
    weights: weights::WeightState,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    rigged_join_previews:Vec<rigged_join::CharacterJoinPreview>,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    workbench_briefs:Vec<character_workbench_brief::Brief>,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    masked_requests:Vec<registered_masked_request::MaskedRequest>,
    #[serde(default)]
    delivery: final_export::FinalState,
}
impl Default for Route {
    fn default() -> Self {
        Self {
            format: 1,
            revision: 0,
            completed: 0,
            items: BTreeMap::new(),
            mesh_pair_receipt: None,
            view_batch_receipt: None,
            fbx_inputs: Vec::new(),
            obj_inputs: Vec::new(),
            gltf_inputs: Vec::new(),
            mesh_restores: Vec::new(),
            mesh_rejections: Vec::new(),
            texture_rejections: BTreeMap::new(),
            texture_approvals: BTreeMap::new(),
            texture_corrections: BTreeMap::new(),
            return_approvals: BTreeMap::new(),
            return_rejections: BTreeMap::new(),
            return_restores: BTreeMap::new(),
            manual_view_prompts: BTreeMap::new(),
            depth_parents: BTreeMap::new(),
            depth_revision_notes: BTreeMap::new(),
            color_reconstruction_notes: BTreeMap::new(),
            character_plan: character_reference_plan::PlanState::default(),
            head_hair_mode: None,
            source: Vec::new(),
            floors: BTreeMap::new(),
            groups: groups::GroupState::default(),
            assembly: assembly::AssemblyState::default(),
            rig: rig::RigState::default(),
            polish: polish::PolishState::default(),
            weights: weights::WeightState::default(),
            rigged_join_previews:Vec::new(),
            workbench_briefs:Vec::new(),
            masked_requests:Vec::new(),
            delivery: final_export::FinalState::default(),
        }
    }
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn marked(path: &Path) -> R<File> {
    let m = fs::symlink_metadata(path).map_err(err)?;
    if !m.file_type().is_file() {
        return Err("Expected a regular file, not a link.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err("Reparse points are not accepted.".into());
        }
    }
    File::open(path).map_err(err)
}
fn owned_dir(path: &Path, create: bool) -> R<PathBuf> {
    if create {
        match fs::create_dir(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(err(e)),
        }
    }
    let m = fs::symlink_metadata(path).map_err(err)?;
    let canonical = path.canonicalize().map_err(err)?;
    if !m.file_type().is_dir() || canonical != path {
        return Err("Production data may not point outside its folder.".into());
    }
    Ok(canonical)
}
fn check_artifact(dir: &Path, a: &Artifact) -> R<()> {
    let path = a.path(dir);
    let mut f = marked(&path)?;
    if f.metadata().map_err(err)?.len() != a.bytes {
        return Err("Stored production file has changed.".into());
    }
    let mut hasher = Sha256::new();
    if io::copy(&mut f, &mut hasher).map_err(err)? != a.bytes
        || format!("{:x}", hasher.finalize()) != a.sha256
    {
        return Err("Production checksum mismatch.".into());
    }
    Ok(())
}
fn store_bytes(dir: &Path, a: &Artifact, bytes: &[u8]) -> R<()> {
    let output = owned_dir(&dir.join(FILES), true)?;
    let target = a.path(dir);
    if fs::symlink_metadata(&target).is_ok() {
        return check_artifact(dir, a);
    }
    let mut tmp = tempfile::NamedTempFile::new_in(&output).map_err(err)?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(err)?;
    tmp.persist_noclobber(target).map_err(err)?;
    sync_dir(&output);
    Ok(())
}
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = dir;
}
impl Route {
    pub fn open(dir: &Path) -> R<Self> {
        let p = dir.join(INDEX);
        match fs::symlink_metadata(&p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(err(e)),
            Ok(_) => Self::from_stream(marked(&p)?),
        }
    }

    pub(crate) fn read_owned_review_route(root: &Path, id: &str) -> R<Self> {
        use crate::projects;
        if !crate::characters::valid_id(id) {
            return Err("Use an exact character card ID.".into());
        }
        let folder = Path::new("characters").join(id);
        if !projects::checked(root, &folder)?.is_some_and(|m| m.is_dir()) {
            return Err("The exact character folder is missing.".into());
        }
        let member = folder.join(INDEX);
        if projects::checked(root, &member)?.is_some() {
            projects::open_regular_member(root, &member).and_then(Self::from_stream)
        } else {
            Ok(Self::default())
        }
    }

    /// Read the exact owned Source artwork route without creating an index.
    /// Older cards may not have entered production yet.
    pub(crate) fn open_character_source(root: &Path, id: &str) -> R<Self> {
        let route = Self::read_owned_review_route(root, id)?;
        if route.completed != 0 {
            return Err("Reopen Source artwork explicitly before adding or refreshing sources.".into());
        }
        Ok(route)
    }

    fn from_stream(file: impl Read) -> R<Self> {
        let mut bytes = Vec::new();
        file.take(MAX_INDEX + 1)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Production index is too large.".into());
        }
        let state: Self = serde_json::from_slice(&bytes).map_err(err)?;
        state.validate()?;
        Ok(state)
    }
    fn validate(&self) -> R<()> {
        self.validate_with_rig_return_revision(self.revision)
    }
    fn validate_with_rig_return_revision(&self, rig_return_revision: u64) -> R<()> {
        if self.format != 1 || self.completed > IMPLEMENTED || self.items.len() > 164 {
            return Err("Invalid production state.".into());
        }
        for (key, versions) in &self.items {
            let s = slot_for(key).ok_or("Unknown production slot.")?;
            if versions.is_empty() || versions.len() > 8 || versions.iter().any(|a| !a.valid(s)) {
                return Err("Invalid production artifact history.".into());
            }
        }
        self.validate_fbx_inputs()?;
        self.validate_obj_inputs()?;
        self.validate_gltf_inputs()?;
        self.validate_mesh_restores()?;
        self.validate_mesh_rejections()?;
        self.validate_texture_rejections()?;
        self.validate_texture_corrections()?;
        self.validate_texture_approvals()?;
        self.validate_view_prompts()?;
        self.validate_depth_parents()?;
        self.validate_depth_revision_notes()?;
        self.validate_color_reconstruction_notes()?;
        if !self.character_plan.valid() {
            return Err("Invalid saved Character reference plan.".into());
        }
        if self.source.iter().any(|id| !valid_digest(id))
            || self.completed > 0 && self.source.is_empty()
            || self
                .floors
                .iter()
                .any(|(key, &floor)| self.items.get(key).is_none_or(|v| floor > v.len()))
        {
            return Err("Invalid production lineage.".into());
        }
        for phase in [1, 4, 6].into_iter().filter(|&p| p < self.completed) {
            if slots(phase).iter().any(|s| self.get(*s).is_none()) {
                return Err("Completed production stage is missing input files.".into());
            }
        }
        self.validate_groups()?;
        self.validate_assembly()?;
        self.validate_rig(rig_return_revision)?;
        self.validate_polish()?;
        self.validate_weights()?;
        if self.rigged_join_previews.len()>8 || self.rigged_join_previews.iter().any(|r|!r.valid()){
            return Err("Invalid saved Character rigged join preview.".into());
        }
        if self.workbench_briefs.len()>8 || self.workbench_briefs.iter().any(|r|!r.valid())
            || self.workbench_briefs.iter().map(|r|&r.artifact().sha256).collect::<std::collections::BTreeSet<_>>().len()!=self.workbench_briefs.len() {
            return Err("Invalid saved Character Workbench request index.".into());
        }
        if self.masked_requests.len()>registered_masked_request::MAX_PACKAGES
            || self.masked_requests.iter().any(|r|!r.valid())
            || self.masked_requests.iter().map(|r|&r.intent_sha256).collect::<std::collections::BTreeSet<_>>().len()!=self.masked_requests.len() {
            return Err("Invalid saved Character masked request index.".into());
        }
        self.validate_final()?;
        let expected = self.stage_slots(8);
        if self
            .items
            .keys()
            .filter_map(|key| slot_for(key))
            .any(|slot| {
                matches!(slot, Slot::Texture(..))
                    && self.get(slot).is_some()
                    && (self.completed < 8 || !expected.contains(&slot))
            })
        {
            return Err("Texture references do not belong to the current partition.".into());
        }

        if self.completed > 8
            && self
                .stage_slots(8)
                .iter()
                .any(|slot| self.get(*slot).is_none())
        {
            return Err("Completed texture stage has missing reference pairs.".into());
        }
        Ok(())
    }
    pub fn stage_slots(&self, phase: usize) -> Vec<Slot> {
        let n = self.group_run().map_or(0, |run| run.groups.len()) as u8;
        if phase == 9 {
            return (0..n).map(Slot::Return).collect();
        }
        if phase != 8 {
            return slots(phase);
        }
        (0..n)
            .flat_map(|i| [Slot::Texture(i, Face::Front), Slot::Texture(i, Face::Back)])
            .collect()
    }
    pub fn slot_label(&self, slot: Slot) -> String {
        if let Slot::Texture(i, face) = slot
            && let Some(group) = self.group_run().and_then(|r| r.groups.get(i as usize))
        {
            return format!("{} · {}", group.name, face.key());
        }
        if let Slot::Return(i) = slot
            && let Some(group) = self.group_run().and_then(|r| r.groups.get(i as usize))
        {
            return format!("{} · texture return", group.name);
        }
        slot.key()
    }
    pub fn get(&self, slot: Slot) -> Option<&Artifact> {
        let key = slot.key();
        let data = self.items.get(&key)?;
        if data.len() > self.floors.get(&key).copied().unwrap_or(0)
            && !self.mesh_version_rejected(slot, data.len() - 1)
            && !self.texture_version_rejected(slot, data.len() - 1)
            && !self.return_version_rejected(slot, data.len() - 1)
        {
            data.last()
        } else {
            None
        }
    }
    pub fn check_source(&self, references: &[String]) -> R<()> {
        if self.completed > 0 && self.source != references {
            return Err(
                "Source references changed. Reopen Source artwork before continuing.".into(),
            );
        }
        Ok(())
    }
    pub(crate) fn live_rigged_join_previews(&self)->impl Iterator<Item=&rigged_join::CharacterJoinPreview>{
        self.rigged_join_previews.iter().filter(move |preview|self.completed==14 &&
            self.texture_candidate().is_some_and(|t|preview.applies_to(t)))
    }
    pub(crate) fn verify_rigged_join_preview(&self,dir:&Path,sha:&str)->R<glb::Scene>{
        if Self::open(dir)?!=*self{
            return Err("The production route changed. Reopen this saved Character.".into());
        }
        let candidate=self.live_rigged_join_previews().find(|p|p.audit_id()==sha)
            .ok_or("That rigged join no longer matches the approved texture master.")?;
        candidate.verify_registered(dir)?;
        let src=candidate.preview_artifact();
        let data=glb::load_sized_verified_stream(PathBuf::from(&src.original),marked(&src.path(dir))?,src.bytes,&src.sha256)?;
        if Self::open(dir)?!=*self{
            return Err("The production route changed before proving the rigged preview.".into());
        }
        Ok(data)
    }
    pub(crate) fn rigged_join_previews(&self)->Vec<serde_json::Value>{
        self.rigged_join_previews.iter().map(|record|{
            let mut data=record.information();
            let active=self.completed==14 && self.texture_candidate().is_some_and(|t|record.applies_to(t));
            data["matchesActiveTextureMaster"]=serde_json::json!(active);
            if self.joined_weight_audit()==Some(record.audit_id()) {
                data["usedByWeightCleanup"]=serde_json::json!(true);
                data["status"]=serde_json::json!("selected-weight-input");
            } else if !active {
                data["status"]=serde_json::json!("earlier-inspection");
            }
            data
        }).collect()
    }
    pub fn backup_paths(dir: &Path) -> R<Vec<PathBuf>> {
        let r = Self::open(dir)?;
        if !dir.join(INDEX).is_file() {
            return Ok(Vec::new());
        }
        let mut files = std::collections::BTreeSet::from([dir.join(INDEX)]);
        if !r.items.is_empty()
            || r.group_artifacts().next().is_some()
            || r.assembly_artifacts().next().is_some()
            || r.rig_artifacts().next().is_some()
            || r.polish_artifacts().next().is_some()
            || r.weight_artifacts().next().is_some()
            || !r.rigged_join_previews.is_empty()
            || !r.workbench_briefs.is_empty()
            || !r.masked_requests.is_empty()
            || r.final_artifacts().next().is_some()
        {
            owned_dir(&dir.join(FILES), false)?;
        }
        for a in r
            .items
            .values()
            .flatten()
            .chain(r.fbx_inputs.iter().map(|item| &item.source))
            .chain(r.obj_artifacts())
            .chain(r.gltf_artifacts())
            .chain(r.group_artifacts())
            .chain(r.assembly_artifacts())
            .chain(r.rig_artifacts())
            .chain(r.polish_artifacts())
            .chain(r.weight_artifacts())
            .chain(r.rigged_join_previews.iter().flat_map(rigged_join::CharacterJoinPreview::artifacts))
            .chain(r.workbench_briefs.iter().map(character_workbench_brief::Brief::artifact))
            .chain(r.masked_requests.iter().flat_map(registered_masked_request::MaskedRequest::artifacts))
            .chain(r.final_artifacts())
        {
            let p = a.path(dir);
            if marked(&p)?.metadata().map_err(err)?.len() != a.bytes {
                return Err("Production file size changed.".into());
            }
            files.insert(p);
        }
        files.extend(r.character_plan.backup_paths(dir)?);
        Ok(files.into_iter().collect())
    }
    pub(crate) fn lease(dir: &Path) -> R<File> {
        owned_dir(dir, false)?;
        crate::projects::lease(dir, ".production.lock")
    }

    pub(crate) fn guard(&self, dir: &Path) -> R<File> {
        let f = Self::lease(dir)?;
        crate::characters::require_active_managed_folder(dir)?;
        if Self::open(dir)? != *self {
            return Err("Production changed. Reload before saving.".into());
        }
        Ok(f)
    }
    /// Called only with the production lease while the card is still archived.
    /// Rotate optimistic write proofs without touching stages or artifacts.
    pub(crate) fn retire_archived_card_ticket(dir: &Path) -> R<()> {
        Self::open(dir)?.save(dir)
    }

    fn save(&mut self, dir: &Path) -> R<()> {
        let revision = self
            .revision
            .checked_add(1)
            .ok_or("Production revision limit reached.")?;
        // A new rig restoration records the source revision. Only its
        // origin check is relative to the revision about to be persisted.
        self.validate_with_rig_return_revision(revision)?;
        self.revision = revision;
        if self.mesh_pair_receipt.as_ref().is_some_and(|r| r.published_revision != revision) {
            self.mesh_pair_receipt = None;
        }
        if self.view_batch_receipt.as_ref().is_some_and(|r| r.published_revision != revision) {
            self.view_batch_receipt = None;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(err)?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Production index is too large.".into());
        }
        let mut f = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
        f.write_all(&bytes).map_err(err)?;
        f.as_file().sync_all().map_err(err)?;
        f.persist(dir.join(INDEX)).map_err(err)?;
        sync_dir(dir);
        Ok(())
    }
    fn check_stage(&self, slot: Slot) -> R<()> {
        if self.completed == slot.phase() && self.stage_slots(self.completed).contains(&slot) {
            Ok(())
        } else {
            Err("Open the input's active production stage before changing it.".into())
        }
    }
    pub fn ingest(&self, dir: &Path, slot: Slot, path: &Path) -> R<Self> {
        self.check_stage(slot)?;
        let (a, bytes) = Self::prepare_ingest(slot, path, marked(path)?, None, None)?;
        let _lock = self.guard(dir)?;
        self.record_ingest(dir, slot, a, &bytes)
    }

    fn prepare_ingest(
        slot: Slot,
        path: &Path,
        mut file: File,
        expected_size: Option<u64>,
        expected_digest: Option<&str>,
    ) -> R<(Artifact, std::sync::Arc<Vec<u8>>)> {
        let limit = if slot.model() { MAX_MODEL } else { MAX_IMAGE };
        let size = file.metadata().map_err(err)?.len();
        if size == 0 || size > limit {
            return Err("Production input is empty or too large.".into());
        }
        if expected_size.is_some_and(|expected| size != expected) {
            return Err("Production input changed before decoding.".into());
        }
        let original: String = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .filter(|c| !c.is_control())
            .take(160)
            .collect();
        let (bytes, extension, triangles) = if slot.model() {
            if !path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("glb"))
            {
                return Err("This native step accepts one self-contained GLB per slot; unpack Tripo ZIP first.".into());
            }
            let scene = if let (Some(size), Some(sha)) = (expected_size, expected_digest) {
                glb::load_sized_verified_stream(path.into(), file, size, sha)?
            } else {
                glb::load_stream(path.into(), file, None)?
            };
            if matches!(slot, Slot::Return(_))
                && !scene.parts.iter().any(|p| {
                    scene
                        .materials
                        .get(p.mat)
                        .is_some_and(|m| m.albedo.is_some())
                })
            {
                return Err(
                    "A textured return needs an embedded Base Color map used by its mesh.".into(),
                );
            }

            let n = scene.triangles;
            (scene.bytes, "glb", Some(n))
        } else {
            let mut raw = Vec::with_capacity((size + 1) as usize);
            Read::by_ref(&mut file)
                .take(size + 1)
                .read_to_end(&mut raw)
                .map_err(err)?;
            if raw.len() as u64 != size {
                return Err("Image changed during import.".into());
            }
            let (ext, decoded) = decode_image(&raw)?;
            if matches!(slot, Slot::View(_, _, true)) {
                validate_depth_pixels(&decoded)?;
            }
            (raw.into(), ext, None)
        };
        let a = Artifact {
            sha256: digest(&bytes),
            original: if original.is_empty() {
                slot.key()
            } else {
                original
            },
            extension: extension.into(),
            bytes: bytes.len() as u64,
            triangles,
        };
        Ok((a, bytes))
    }

    // Only called while holding this route's guard. The UI can keep its
    // normal revision behavior; stricter callers set their own slot policy.
    fn record_ingest(&self, dir: &Path, slot: Slot, a: Artifact, bytes: &[u8]) -> R<Self> {
        self.record_ingest_set(dir, &[(slot, &a, bytes)])
    }

    // One publication for the index, after every input and the complete
    // prospective route have passed validation, while holding the route lock.
    fn record_ingest_set(&self, dir: &Path, inputs: &[(Slot, &Artifact, &[u8])]) -> R<Self> {
        if inputs.iter().any(|(slot, _, _)| view_pairing::color_for_depth(*slot).is_some()) {
            return self.record_depth_ingest_set(dir, inputs);
        }
        let mut next = self.clone();
        let mut writes = Vec::new();
        for &(slot, a, bytes) in inputs {
            if next.get(slot).is_some_and(|v| v.sha256 == a.sha256) && !next.texture_accepted(slot)
            {
                continue;
            }
            let versions = next.items.entry(slot.key()).or_default();
            if versions.len() >= 8 {
                return Err("This slot already has eight immutable revisions.".into());
            }
            versions.push(a.clone());
            next.texture_approvals.remove(&slot.key());
            if matches!(slot, Slot::Return(_)) {
                next.return_approvals.remove(&slot.key());
                next.invalidate_assembly();
            }
            writes.push((a, bytes));
        }
        if writes.is_empty() {
            return Ok(next);
        }
        if next.revision == u64::MAX {
            return Err("Production revision limit reached.".into());
        }
        next.validate()?;
        for (a, bytes) in writes {
            store_bytes(dir, a, bytes)?;
        }
        // Interrupted I/O can leave unbound content objects, but never a
        // partially published batch. Do not remove any content addresses.
        next.save(dir)?;
        Ok(next)
    }
    pub fn advance(&self, dir: &Path, references: &[String]) -> R<Self> {
        self.check_source(references)?;
        let phase = self.completed;
        if phase == 0 && self.character_plan_enabled() {
            return Err("Check the active reference plan in Source artwork before continuing.".into());
        }
        if matches!(phase, 1 | 2) {
            let _lock = self.guard(dir)?;
            return self.advance_view_review_locked(dir, || Ok(()));
        }
        match phase {
            0 if references.is_empty() => {
                return Err("Add at least one source reference on the character card.".into());
            }
            4 | 6 => {
                for slot in slots(phase) {
                    let a = self.get(slot).ok_or_else(|| {
                        if self.rejected_mesh(slot).is_some() {
                            format!(
                                "{} was rejected. Import or restore a model before confirming.",
                                slot.key()
                            )
                        } else {
                            format!("Missing {}.", slot.key())
                        }
                    })?;
                    check_artifact(dir, a)?;
                    self.check_mesh_source(dir, slot)?;
                    self.check_obj_source(dir, slot)?;
                    self.check_gltf_source(dir, slot)?;
                }
            }
            7 => self.verify_partition(dir)?,
            9 => self.verify_fitted(dir)?,
            12 => self.verify_returned(dir)?,
            13 => self.verify_texture(dir)?,
            14 => self.verify_weights(dir)?,
            15 => self.verify_final(dir)?,
            8 => {
                return Err(
                    "Create the Tripo texture packages after reviewing the front/back pairs."
                        .into(),
                );
            }
            0 | 11 => (),
            3 | 5 => return Err("Generate the actual Tripo handoff folder first.".into()),
            _ => {
                return Err(
                    "The following production stages are not yet available in the native client."
                        .into(),
                );
            }
        }
        let _lock = self.guard(dir)?;
        if phase == 9 {
            self.verify_fitted(dir)?;
        } else if phase == 11 {
            self.verify_manual_rig_continue(dir)?;
        } else if phase == 12 {
            self.verify_returned(dir)?;
        } else if phase == 13 {
            self.verify_texture(dir)?;
        } else if phase == 14 && self.joined_weight_audit().is_some() {
            self.verify_weights(dir)?;
        }
        let mut next = self.clone();
        if phase == 0 {
            next.source = references.to_vec();
        }
        next.completed += 1;
        next.save(dir)?;
        Ok(next)
    }
    pub fn reopen(&self, dir: &Path, phase: usize) -> R<Self> {
        if phase >= self.completed || phase >= IMPLEMENTED {
            return Err("Only a completed stage can be reopened.".into());
        }
        let _lock = self.guard(dir)?;
        let mut next = self.reopened_state(phase);
        next.save(dir)?;
        Ok(next)
    }

    pub(crate) fn repair_head_fit(&self, dir: &Path) -> R<Self> {
        if self.completed < 10 || self.fitted().is_none() {
            return Err("Confirm a head fit before returning from rig production.".into());
        }
        let _lock = self.guard(dir)?;
        let mut next = self.reopened_state(9);
        next.invalidate_fitted();
        next.save(dir)?;
        Ok(next)
    }

    fn reopened_state(&self, phase: usize) -> Self {
        let mut next = self.clone();
        next.completed = phase;
        next.reopen_groups(phase);
        next.reopen_rig(phase);
        next.reopen_polish(phase);
        next.reopen_weights(phase);
        next.reopen_final(phase);
        if phase < 9 {
            next.texture_approvals.clear();
            next.return_approvals.clear();
            next.invalidate_assembly();
        }
        for (key, records) in &next.items {
            if slot_for(key).is_some_and(|slot| slot.phase() > phase) {
                next.floors.insert(key.clone(), records.len());
            }
        }
        next
    }
    pub fn handoff(&self, dir: &Path, destination: &Path) -> R<(Self, PathBuf)> {
        let phase = self.completed;
        if phase == 8 {
            return self.texture_handoff(dir, destination);
        }
        if phase == 11 {
            return self.rig_handoff(dir, destination);
        }
        let _lock = self.guard(dir)?;
        self.early_handoff_locked(dir, destination, || Ok(()))
    }

    fn early_handoff_locked(
        &self, dir: &Path, destination: &Path, admit: impl FnOnce() -> R<()>,
    ) -> R<(Self, PathBuf)> {
        let phase = self.completed;
        let inputs = early_handoff_slots(phase).ok_or("There is no handoff at this stage.")?;
        let target = destination.canonicalize().map_err(err)?;
        if !destination.is_absolute()
            || !target.is_dir()
            || crate::projects::reserved_storage(&target)
        {
            return Err("Select an existing folder outside any managed project or backup.".into());
        }
        let depth_views = if phase == 3 { self.verified_depth_views(dir)? } else { Vec::new() };
        let stage = tempfile::Builder::new()
            .prefix(if phase == 3 {
                "Tripo-Mesh-"
            } else {
                "Tripo-Segmentation-"
            })
            .tempdir_in(&target)
            .map_err(err)?;
        let mut manifest = Vec::new();
        for slot in inputs {
            let a = self
                .get(slot)
                .ok_or_else(|| format!("Missing {}", slot.key()))?;
            check_artifact(dir, a)?;
            let name = format!("{}.{}", slot.key(), a.extension);
            let mut from = marked(&a.path(dir))?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(stage.path().join(&name))
                .map_err(err)?;
            io::copy(&mut from, &mut out).map_err(err)?;
            out.sync_all().map_err(err)?;
            let mut checksum = Sha256::new();
            if io::copy(
                &mut File::open(stage.path().join(&name)).map_err(err)?,
                &mut checksum,
            )
            .map_err(err)?
                != a.bytes
                || format!("{:x}", checksum.finalize()) != a.sha256
            {
                return Err("Exported handoff failed its checksum.".into());
            }
            manifest.push(serde_json::json!({"slot":slot.key(),"path":name,"sha256":a.sha256,"bytes":a.bytes}));
        }
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(stage.path().join("handoff.json"))
            .map_err(err)?;
        serde_json::to_writer_pretty(
            &mut f,
            &serde_json::json!({"format":1,"step":STEPS[phase].0,"files":manifest}),
        )
        .map_err(err)?;
        f.sync_all().map_err(err)?;
        sync_dir(stage.path());
        for stamp in depth_views {
            stamp.recheck(dir).map_err(|_| "A Color or Depth file changed during the handoff. Reopen Views.")?;
        }
        admit()?;
        let mut next = self.clone();
        next.completed += 1;
        next.save(dir)?;
        let package = stage.keep();
        sync_dir(&target);
        Ok((next, package))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn triangles(n: usize) -> Vec<u8> {
        let size = 36 * n;
        let mut j=serde_json::to_vec(&serde_json::json!({
            "asset":{"version":"2.0"},"buffers":[{"byteLength":size}],
            "bufferViews":[{"buffer":0,"byteLength":size}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3*n,"type":"VEC3","min":[0,0,0],"max":[1,1+2*(n-1),0]}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
            "nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}],"scene":0
        })).unwrap();
        j.resize(j.len().next_multiple_of(4), b' ');
        let mut out = b"glTF".to_vec();
        for m in [2, (28 + j.len() + size) as u32, j.len() as u32] {
            out.extend(m.to_le_bytes());
        }
        out.extend(b"JSON");
        out.extend(j);
        out.extend((size as u32).to_le_bytes());
        out.extend(b"BIN\0");
        for i in 0..n {
            let y = 2.0 * i as f32;
            for x in [0_f32, y, 0., 1., y, 0., 0., y + 1., 0.] {
                out.extend(x.to_le_bytes());
            }
        }
        out
    }
    #[test]
    fn native_route_packages_validated_inputs_and_keeps_model_review_untouched() {
        let t = tempfile::tempdir().unwrap();
        let lib = crate::projects::Library::at(t.path().join("app"));
        let project = lib.create("Guided fixture").unwrap();
        let cat = crate::characters::Catalog::default()
            .create(&project.root, "Lantern keeper")
            .unwrap();
        let card = cat.selected().unwrap();
        let dir = card.path(&project.root);
        let image = t.path().join("source.png");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([1, 60, 120, 255]))
            .save(&image)
            .unwrap();
        let cat = cat
            .import_reference(&project.root, &card.id, &image)
            .unwrap();
        let src = cat
            .selected()
            .unwrap()
            .references
            .iter()
            .map(|r| r.digest().to_owned())
            .collect::<Vec<_>>();
        let export = t.path().join("handoffs");
        fs::create_dir(&export).unwrap();
        let mut r = Route::open(&dir).unwrap();
        assert!(r.advance(&dir, &[]).is_err());
        r = r.advance(&dir, &src).unwrap();
        assert!(r.advance(&dir, &src).is_err());
        let depth = t.path().join("depth.png");
        image::GrayImage::from_fn(32, 32, |x, y| image::Luma([(x * 4 + y * 4) as u8]))
            .save(&depth)
            .unwrap();
        assert!(
            r.ingest(&dir, Slot::View(Part::Head, Face::Front, true), &image)
                .is_err()
        );
        for slot in slots(1) {
            let path = if matches!(slot, Slot::View(_, _, true)) {
                &depth
            } else {
                &image
            };
            r = r.ingest(&dir, slot, path).unwrap();
        }
        r = r.advance(&dir, &src).unwrap();
        assert!(r.advance(&dir, &["f".repeat(64)]).is_err());
        r = r.advance(&dir, &src).unwrap();
        let inspect = |r: &Route| {
            let req = serde_json::from_value(serde_json::json!({
                "projectId":project.info.id,"id":card.id,"expectedRevision":r.revision
            }))
            .unwrap();
            let state = fs::read(dir.join(INDEX)).unwrap();
            let evidence = inspect_handoff(&project.root, &project.info.id, req).unwrap();
            assert_eq!(fs::read(dir.join(INDEX)).unwrap(), state);
            assert_eq!(evidence["inputsReady"], true);
            assert_eq!(evidence["deliveryVerification"], "notChecked");
            evidence
        };
        let compare = |evidence: serde_json::Value, folder: &Path| {
            let manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(folder.join("handoff.json")).unwrap()).unwrap();
            assert_eq!(evidence["currentStepKey"], manifest["step"]);
            let checked = evidence["files"].as_array().unwrap();
            let written = manifest["files"].as_array().unwrap();
            assert_eq!(checked.len(), written.len());
            for (file, exported) in checked.iter().zip(written) {
                assert_eq!(file["slot"], exported["slot"]);
                assert_eq!(file["artifact"]["sha256"], exported["sha256"]);
                assert_eq!(file["artifact"]["bytes"], exported["bytes"]);
                assert_eq!(file["byteVerification"], "sha256Matched");
            }
        };
        let evidence = inspect(&r);
        let (next, mesh) = r.handoff(&dir, &export).unwrap();
        assert_eq!(
            fs::read(mesh.join("depth-head-front.png")).unwrap(),
            fs::read(&depth).unwrap()
        );
        assert_eq!(fs::read_dir(&mesh).unwrap().count(), 17);
        compare(evidence, &mesh);
        r = next;
        let model = t.path().join("tripo.glb");
        fs::write(&model, triangles(1)).unwrap();
        for slot in slots(4) {
            r = r.ingest(&dir, slot, &model).unwrap();
        }
        r = r.advance(&dir, &src).unwrap();
        let evidence = inspect(&r);
        let (next, seg) = r.handoff(&dir, &export).unwrap();
        compare(evidence, &seg);
        assert_eq!(
            fs::read(seg.join("mesh-head.glb")).unwrap(),
            fs::read(&model).unwrap()
        );
        r = next;
        for slot in slots(6) {
            r = r.ingest(&dir, slot, &model).unwrap();
        }
        r = r.advance(&dir, &src).unwrap();
        assert_eq!(r.completed, 7);
        assert!(r.advance(&dir, &src).is_err());
        assert!(!dir.join("review.json").exists());
        assert_eq!(Route::open(&dir).unwrap(), r);
        let snapshot = lib.backup(&project, None).unwrap();
        let restored = lib.restore(&snapshot).unwrap();
        assert_eq!(Route::open(&card.path(&restored.root)).unwrap(), r);
        let clean = r.reopen(&dir, 2).unwrap();
        assert!(clean.get(Slot::Mesh(Part::Head, false)).is_none());
        assert_eq!(clean.items["mesh-head"].len(), 1);
        assert!(
            clean
                .get(Slot::View(Part::Head, Face::Front, true))
                .is_some()
        );
        assert!(r.reopen(&dir, 0).is_err()); // stale writer must reload
    }
}


#[cfg(unix)]
#[test]
fn owned_review_route_reads_exact_saved_history_refuses_symlink_and_does_not_save() {
    let dir = tempfile::tempdir().unwrap();
    let library = crate::projects::Library::at(dir.path().join("library"));
    let project = library.create("Exact review route").unwrap();
    let root = &project.root;
    let catalog = crate::characters::Catalog::open(root).unwrap().create(root, "Review only").unwrap();
    let id = catalog.selected().unwrap().id.clone();
    let path = catalog.selected().unwrap().path(root);
    let png = dir.path().join("disposable-reference.png");
    image::RgbaImage::from_pixel(32,32,image::Rgba([90,122,160,255])).save(&png).unwrap();
    let catalog = catalog.import_reference(root,&id,&png).unwrap();
    let refs = catalog.selected().unwrap().references.iter().map(|r|r.digest().to_owned()).collect::<Vec<_>>();
    let route = Route::open(&path).unwrap().advance(&path,&refs).unwrap();
    let saved = std::fs::read(path.join(INDEX)).unwrap();
    assert_eq!(route.completed,1);
    assert_eq!(Route::read_owned_review_route(root,&id).unwrap(),route);
    assert_eq!(std::fs::read(path.join(INDEX)).unwrap(),saved);
    assert!(Route::read_owned_review_route(root,"../../foreign").is_err());
    let displaced=dir.path().join("foreign-production.json");
    std::fs::rename(path.join(INDEX),&displaced).unwrap();
    std::os::unix::fs::symlink(&displaced,path.join(INDEX)).unwrap();
    assert!(Route::read_owned_review_route(root,&id).is_err());
    assert_eq!(std::fs::read(displaced).unwrap(),saved);
}
