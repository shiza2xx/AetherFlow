//! Saved Asset Studio job drafts, separate from manual Prop jobs and finished Assets.
pub(crate) mod archive;
pub(crate) mod assembly;
pub(crate) mod catalog;
pub(crate) mod composition;
pub(crate) mod planner_link;
pub(crate) mod reference_plan;
use crate::projects;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(crate) const INDEX: &str = "asset-studio-jobs.json";
pub(crate) const SOURCES: &str = "asset-studio-sources";
const LOCK: &str = ".asset-studio-jobs.lock";
const MAX_JOBS: usize = 128;
const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
const JOB: &str = "asset-studio-job-";
const WORKFLOW: &str = "asset-studio-workflow-";
const STAGES: [&str; 5] = ["source", "composition", "images", "geometry", "assembly"];
const CONTRACT: &str = "native_asset_studio_draft_v1";
type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Mode {
    Composite,
    PropSet,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ImageMode {
    #[default]
    Codex,
    Manual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Stage {
    #[default]
    Source,
    Composition,
    Images,
    Geometry,
    Assembly,
}

impl Stage {
    fn is_source(&self) -> bool {
        *self == Self::Source
    }

    pub(super) fn shows_geometry_results(self) -> bool {
        matches!(self, Self::Geometry | Self::Assembly)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Create {
    project_id: String,
    name: String,
    mode: Mode,
    #[serde(default)]
    image_generation_mode: ImageMode,
    target: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Draft {
    pub id: String,
    workflow_id: String,
    pub name: String,
    pub mode: Mode,
    pub image_generation_mode: ImageMode,
    pub target: String,
    #[serde(default, skip_serializing_if = "Stage::is_source")]
    pub stage: Stage,
    // Archive and Restore fence previously displayed drafts/revision tokens.
    // This is a concurrency field, not evidence about the asset's content.
    #[serde(default, skip_serializing_if = "archive::never_archived")]
    lifecycle_generation: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inclusions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclusions: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dimensions: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<SourceCrop>,
    #[serde(default, skip_serializing_if = "reference_plan::State::is_empty")]
    pub reference_plan: reference_plan::State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog: Option<catalog::Pending>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    accepted_catalog: Option<catalog::Pending>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog_review_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    depth_enabled: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::saved_prompt::Records::is_empty"
    )]
    manual_color_prompts: catalog::image_roles::saved_prompt::Records,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::saved_prompt::Records::is_empty"
    )]
    manual_depth_prompts: catalog::image_roles::saved_prompt::Records,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::candidate::Records::is_empty"
    )]
    color_candidates: catalog::image_roles::candidate::Records,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::depth_candidate::Records::is_empty"
    )]
    depth_candidates: catalog::image_roles::depth_candidate::Records,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::Records::is_empty"
    )]
    shared_sheets: catalog::image_roles::shared_sheet::Records,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::PendingReturns::is_empty"
    )]
    shared_sources: catalog::image_roles::shared_sheet::PendingReturns,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::SharedGeometryReturns::is_empty"
    )]
    shared_geometry_returns: catalog::image_roles::shared_sheet::SharedGeometryReturns,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::SharedMaterialReturns::is_empty"
    )]
    shared_material_returns: catalog::image_roles::shared_sheet::SharedMaterialReturns,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::module_return::Records::is_empty"
    )]
    module_returns: catalog::image_roles::module_return::Records,
    #[serde(
        default,
        skip_serializing_if = "catalog::module_unique::Records::is_empty"
    )]
    unique_module_copies: catalog::module_unique::Records,
    #[serde(
        default,
        skip_serializing_if = "catalog::image_roles::foliage::Records::is_empty"
    )]
    foliage_cards: catalog::image_roles::foliage::Records,
    #[serde(default, skip_serializing_if = "assembly::Scenes::is_empty")]
    scenes: assembly::Scenes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Source {
    pub image: crate::gallery::Image,
    preview_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gallery: Option<GalleryOrigin>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GalleryOrigin {
    pub concept_id: String,
    pub concept_name: String,
    pub concept_revision: u64,
}

#[derive(Clone)]
pub(crate) struct GallerySelection {
    project: String,
    pub reference: crate::gallery::AssetReference,
}

pub(crate) fn select_gallery_source(
    root: &Path,
    project: &str,
    concept: &str,
    revision: u64,
    sha: &str,
) -> R<(GallerySelection, Vec<u8>)> {
    check_project(root, project)?;
    let (_lease, reference) = crate::gallery::Gallery::locked_source(root, concept, revision, sha)?;
    let source = LocalSource::from_gallery(root, &reference)?;
    check_project(root, project)?;
    Ok((
        GallerySelection {
            project: project.into(),
            reference,
        },
        source.preview,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub(crate) fn fits(self, (w, h): (u32, u32)) -> bool {
        self.width >= 2
            && self.height >= 2
            && self.x.checked_add(self.width).is_some_and(|x| x <= w)
            && self.y.checked_add(self.height).is_some_and(|y| y <= h)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SourceCrop {
    pub source_sha256: String,
    pub rect: Rect,
}

impl Source {
    fn valid(&self) -> bool {
        valid_text(&self.image.name, 160, false)
            && !self.image.name.contains(['/', '\\'])
            && matches!(self.image.extension.as_str(), "png" | "jpg" | "webp")
            && crate::characters::valid_digest(&self.image.sha256)
            && crate::characters::valid_digest(&self.preview_sha256)
            && self.gallery.as_ref().is_none_or(|g| {
                crate::gallery::valid_concept_id(&g.concept_id)
                    && valid_text(&g.concept_name, 240, false)
                    && g.concept_revision > 0
            })
    }

    fn home(&self, id: &str) -> PathBuf {
        Path::new(SOURCES).join(id).join(&self.image.sha256)
    }

    #[cfg(test)]
    pub(crate) fn preview(&self, root: &Path, id: &str) -> PathBuf {
        root.join(self.home(id)).join("preview.png")
    }

    fn members(&self, id: &str) -> [(PathBuf, &str, u64); 2] {
        let home = self.home(id);
        [
            (
                home.join(format!("original.{}", self.image.extension)),
                &self.image.sha256,
                128 * 1024 * 1024,
            ),
            (
                home.join("preview.png"),
                &self.preview_sha256,
                8 * 1024 * 1024,
            ),
        ]
    }

    fn read_verified_member(root: &Path, (path, hash, limit): (PathBuf, &str, u64)) -> R<Vec<u8>> {
        let file = projects::open_regular_member(root, &path)?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        if len == 0 || len > limit {
            return Err("Saved Asset Studio source exceeds its size limit.".into());
        }
        let mut bytes = Vec::new();
        let (_, actual) = projects::stream(file, &mut bytes, len)?;
        if actual != hash {
            return Err("Saved Asset Studio source or thumbnail failed its SHA-256 check.".into());
        }
        Ok(bytes)
    }

    pub(crate) fn inspect_crop_input(&self, root: &Path, id: &str) -> R<((u32, u32), Vec<u8>)> {
        let [original, preview] = self.members(id);
        let bytes = Self::read_verified_member(root, original)?;
        let size = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| "Cannot read original image format.")?
            .into_dimensions()
            .map_err(|_| "Cannot read original image dimensions.")?;
        if size.0 == 0 || size.1 == 0 || size.0 > 8192 || size.1 > 8192 {
            return Err("Original image dimensions are outside the supported range.".into());
        }
        Ok((size, Self::read_verified_member(root, preview)?))
    }

    pub(crate) fn verify(&self, root: &Path, id: &str) -> R<()> {
        for (path, hash, limit) in self.members(id) {
            let file = projects::open_regular_member(root, &path)
                .map_err(|_| "Cannot open the saved Asset Studio source.")?;
            let len = file
                .metadata()
                .map_err(|_| "Cannot inspect the saved source.")?
                .len();
            if len == 0 || len > limit {
                return Err("Saved Asset Studio source exceeds its size limit.".into());
            }
            let (_, actual) = projects::stream(file, std::io::sink(), len)
                .map_err(|_| "Cannot read the saved Asset Studio source.")?;
            if actual != hash {
                return Err(
                    "Saved Asset Studio source or thumbnail failed its SHA-256 check.".into(),
                );
            }
        }
        Ok(())
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    format: u32,
    // Every production route resolves only this active collection.
    drafts: Vec<Draft>,
    #[serde(
        rename = "archivedDrafts",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    archived_drafts: Vec<archive::Record>,
    // A registered file is not a candidate or a workflow edit. Keep its index
    // in the same atomic document, outside the revisioned job snapshots.
    #[serde(
        rename = "moduleSources",
        default,
        skip_serializing_if = "catalog::image_roles::module_return::Sources::is_empty"
    )]
    module_sources: catalog::image_roles::module_return::Sources,
    #[serde(
        rename = "sharedModelSources",
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::Models::is_empty"
    )]
    shared_model_sources: catalog::image_roles::shared_sheet::Models,
    #[serde(
        rename = "sharedInventories",
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::InventoryOperations::is_empty"
    )]
    shared_inventories: catalog::image_roles::shared_sheet::InventoryOperations,
    #[serde(
        rename = "sharedInspections",
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::InspectionOperations::is_empty"
    )]
    shared_inspections: catalog::image_roles::shared_sheet::InspectionOperations,
    #[serde(rename = "sharedGuides", default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::GuideOperations::is_empty")]
    shared_guides: catalog::image_roles::shared_sheet::GuideOperations,
    #[serde(
        rename = "sharedPartitions",
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::PartitionOperations::is_empty"
    )]
    shared_partitions: catalog::image_roles::shared_sheet::PartitionOperations,
    #[serde(
        rename = "sharedTextureHandoffs",
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::TextureHandoffRecords::is_empty"
    )]
    shared_texture_handoffs: catalog::image_roles::shared_sheet::TextureHandoffRecords,
    #[serde(
        rename = "sharedMaterialSources",
        default,
        skip_serializing_if = "catalog::image_roles::shared_sheet::SharedMaterialSources::is_empty"
    )]
    shared_material_sources: catalog::image_roles::shared_sheet::SharedMaterialSources,
    #[serde(
        rename = "assemblyExports",
        default,
        skip_serializing_if = "assembly::delivery::Exports::is_empty"
    )]
    assembly_exports: assembly::delivery::Exports,
    // One project-local creation receipt per Planner task and per draft.
    // Keep this outside revisioned Drafts and all production input hashes.
    #[serde(
        rename = "plannerLinks",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    planner_links: Vec<planner_link::Link>,
}

fn valid_suffix(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn valid_id(s: &str) -> bool {
    s.strip_prefix(JOB).is_some_and(valid_suffix)
}

fn valid_text(s: &str, max: usize, multiline: bool) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.chars().count() <= max
        && s.chars()
            .all(|c| !c.is_control() || (multiline && matches!(c, '\t' | '\r' | '\n')))
}

const MAX_BRIEF_LINES: usize = 256;
const MAX_BRIEF_LINE: usize = 500;

fn valid_brief_lines(lines: &[String]) -> bool {
    lines.len() <= MAX_BRIEF_LINES
        && lines
            .iter()
            .all(|row| valid_text(row, MAX_BRIEF_LINE, false))
}

fn valid_dimensions(value: &str) -> bool {
    value.chars().count() <= MAX_BRIEF_LINE && !value.chars().any(char::is_control)
}

impl Draft {
    pub(crate) fn same_lifecycle(&self, shown: &Self) -> bool {
        self.id == shown.id && self.lifecycle_generation == shown.lifecycle_generation
    }

    fn require_source_stage(&self) -> R<()> {
        if self.stage != Stage::Source {
            return Err("Return to Source before changing its inputs.".into());
        }
        Ok(())
    }

    fn verify_stage_source(&self, root: &Path) -> R<()> {
        let source = self
            .source
            .as_ref()
            .ok_or("Attach a managed source image to continue.")?;
        if let Some(crop) = &self.crop {
            let (size, _) = source.inspect_crop_input(root, &self.id)?;
            if !crop.rect.fits(size) {
                return Err("The saved crop is outside its original image.".into());
            }
        } else {
            source.verify(root, &self.id)?;
        }
        Ok(())
    }

    fn verify_composition_inputs(&self, root: &Path) -> R<()> {
        self.verify_stage_source(root)?;
        reference_plan::verify_for_composition(root, self)
    }

    fn valid(&self) -> bool {
        valid_id(&self.id)
            && self.workflow_id.strip_prefix(WORKFLOW) == self.id.strip_prefix(JOB)
            && valid_text(&self.name, 240, false)
            && valid_text(&self.target, 4000, true)
            && valid_brief_lines(&self.inclusions)
            && valid_brief_lines(&self.exclusions)
            && valid_dimensions(&self.dimensions)
            && self.reference_plan.valid()
            && catalog::valid(self)
            && self.manual_color_prompts.valid()
            && self.manual_depth_prompts.valid_depth()
            && self.color_candidates.valid()
            && self.color_candidates.job_original_proofs_match(
                self.source.as_ref().map(|s| s.image.sha256.as_str())
            )
            && self.depth_candidates.valid()
            && self.shared_sheets.valid()
            && self
                .module_returns
                .valid(&self.id, &self.workflow_id, self.lifecycle_generation)
            && self.foliage_cards.valid(self)
            && self.scenes.valid()
            && (self.mode == Mode::Composite || self.scenes.is_empty())
            && (self.stage.is_source() || self.source.is_some())
            && self.source.as_ref().is_none_or(Source::valid)
            && self.crop.as_ref().is_none_or(|crop| {
                self.source.as_ref().is_some_and(|source| {
                    crop.source_sha256 == source.image.sha256 && crop.rect.fits((8192, 8192))
                })
            })
    }

    pub(crate) fn exact_view_revision(&self, project: &str) -> u64 {
        catalog::revision(self,project,b"workflow")
    }

    fn detail(&self, project: &str) -> Value {
        let mut detail = json!({
            "contract":CONTRACT,"projectId":project,
            "job":{"id":self.id,"revision":catalog::revision(self,project,b"job"),"workflowId":self.workflow_id,"name":self.name,"mode":self.mode,
                   "imageGenerationMode":self.image_generation_mode,"target":self.target,
                   "referencePlan":self.reference_plan.summary(self),
                   "compositionPlanInput":if self.stage != Stage::Source { reference_plan::active_summary(self) } else { Value::Null },
                   "inclusions":self.inclusions,"exclusions":self.exclusions,"dimensions":self.dimensions,
                   "stage":self.stage,"sourceArtifactId":self.source.as_ref().map(|s| &s.image.sha256),
                   "source":self.source,"sourceCrop":self.crop.as_ref().map(|c| c.rect),
                   "catalogStatus":if self.catalog.is_some() {"pending"} else if self.accepted_catalog.is_some() {"accepted"} else {"idle"},
                   "catalogPreviouslyAccepted":self.catalog.is_some() && self.accepted_catalog.is_some()},
            "workflow":{"id":self.workflow_id,"revision":catalog::revision(self,project,b"workflow"),
                        "assetJobId":self.id,"stages":STAGES,
                        "sharedSources":self.shared_sources.summary(),
                        "sharedGeometryReturns":self.shared_geometry_returns.summary(),
                        "items":catalog::accepted_items(self),"instances":catalog::accepted_instances(self),
                        "catalogAssumptions":catalog::accepted_assumptions(self),
                        "acceptedCatalogCurrent":catalog::accepted_current(self),
                        "depthEnabled":self.depth_enabled,
                        "imageRequirements":if self.stage == Stage::Images { catalog::image_roles::requirements(self) } else { Vec::new() },
                        "catalogProposal":self.catalog.as_ref().map(|c| &c.proposal),
                        "catalogProposalCurrent":self.catalog.as_ref().is_some_and(|c| c.current(self))},
            "sourceReady":self.source.is_some(),"startsGeneration":false
        });
        if let Some(placement) = catalog::placement::summary(self) {
            detail["workflow"]["placementProposal"] = placement;
        }
        if !self.shared_material_returns.is_empty() {
            detail["workflow"]["sharedMaterialReturns"] = self.shared_material_returns.summary();
        }
        if !self.foliage_cards.is_empty() {
            detail["workflow"]["foliageCards"] = self.foliage_cards.summary();
        }
        if self.stage == Stage::Assembly || !self.scenes.is_empty() {
            detail["workflow"]["sceneCandidates"] = self.scenes.summary();
            detail["workflow"]["sceneAcceptedCandidateId"] = json!(self.scenes.accepted_id());
        }
        detail
    }
}

impl Book {
    /// Historical custody and ID reservation, never an active production lookup.
    fn owned_drafts(&self) -> impl Iterator<Item = &Draft> + Clone {
        self.drafts
            .iter()
            .chain(self.archived_drafts.iter().map(|row| &row.draft))
    }

    fn validate(&self) -> R<()> {
        let owned = self.owned_drafts().collect::<Vec<_>>();
        let mut ids = HashSet::new();
        if self.format != 1
            || owned.len() > MAX_JOBS
            || !self
                .drafts
                .iter()
                .all(|d| d.lifecycle_generation.is_multiple_of(2))
            || !self.archived_drafts.iter().all(archive::Record::valid)
            || !owned.iter().all(|r| r.valid() && ids.insert(&r.id))
            || !catalog::disjoint_owned_ids(&owned)
            || !self.module_sources.valid(&owned)
            || !self
                .shared_model_sources
                .valid(&owned, self.module_sources.ids())
            || !self.shared_inventories.valid(&owned)
            || !self.shared_inspections.valid(&self.shared_inventories)
            || !self.shared_guides.valid(&owned)
            || !self
                .shared_partitions
                .valid(&owned, &self.shared_inventories)
            || !self.shared_texture_handoffs.valid(&owned)
            || !self.shared_material_sources.valid(self)
            || !self.assembly_exports.valid(&owned)
            || !planner_link::valid_links(&self.planner_links, &owned)
        {
            return Err("Invalid or duplicate Asset Studio draft records.".into());
        }
        Ok(())
    }

    fn check_size(&self) -> R<()> {
        // Use the reader's actual on-disk limit, including pretty-print overhead.
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|_| "Cannot encode the Asset Studio draft index.")?;
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err("The Asset Studio draft index exceeds its byte limit.".into());
        }
        Ok(())
    }

    fn save(&self, root: &Path) -> R<()> {
        self.check_size()?;
        projects::write_json(root, INDEX, self, false)
            .map_err(|_| "Cannot save the Asset Studio draft index.".into())
    }

    fn load(root: &Path) -> R<Self> {
        if projects::checked(root, Path::new(INDEX))
            .map_err(|_| "Cannot inspect the Asset Studio draft index.")?
            .is_none()
        {
            return Ok(Self {
                format: 1,
                drafts: Vec::new(),
                archived_drafts: Vec::new(),
                module_sources: Default::default(),
                shared_model_sources: Default::default(),
                shared_inventories: Default::default(),
                shared_inspections: Default::default(),
                shared_guides: Default::default(),
                shared_partitions: Default::default(),
                shared_texture_handoffs: Default::default(),
                shared_material_sources: Default::default(),
                assembly_exports: Default::default(),
                planner_links: Vec::new(),
            });
        }
        let mut bytes = Vec::new();
        projects::open_regular_member(root, Path::new(INDEX))
            .map_err(|_| "Cannot open the Asset Studio draft index.")?
            .take(MAX_MANIFEST + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read the Asset Studio draft index.")?;
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err("The Asset Studio draft index exceeds its byte limit.".into());
        }
        let book: Self =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid Asset Studio draft index.")?;
        book.validate()?;
        Ok(book)
    }
}

fn check_project(root: &Path, project: &str) -> R<()> {
    let (actual, info) =
        projects::inspect_project(root).map_err(|_| "Cannot verify the active project.")?;
    if actual != root || info.id != project {
        return Err("The active project changed. Reconnect.".into());
    }
    Ok(())
}

pub(crate) fn backup_files(root: &Path) -> R<Vec<(PathBuf, String)>> {
    let book = Book::load(root)?;
    let owned = book.owned_drafts().collect::<Vec<_>>();
    planner_link::verify_backup_owners(root, &book.planner_links)?;
    let mut files = book.module_sources.backup_files(root)?;
    files.extend(book.shared_model_sources.backup_files(root)?);
    files.extend(book.shared_inventories.backup_files(root)?);
    files.extend(book.shared_guides.backup_files(root)?);
    files.extend(
        book.shared_inspections
            .backup_files(root, &book.shared_inventories)?,
    );
    files.extend(
        book.shared_partitions
            .backup_files(root, &owned, &book.shared_inventories)?,
    );
    files.extend(book.shared_texture_handoffs.backup_files(root, &book)?);
    files.extend(book.shared_material_sources.backup_files(root, &book)?);
    files.extend(book.assembly_exports.backup_files(root, &owned)?);
    for draft in owned {
        files.extend(draft.scenes.backup_files(root, draft)?);
        files.extend(draft.foliage_cards.backup_files(root)?);
        files.extend(reference_plan::backup_files(root, draft)?);
        files.extend(draft.color_candidates.backup_files(root, &draft.id)?);
        files.extend(draft.depth_candidates.backup_files(root, &draft.id)?);
        files.extend(
            draft
                .shared_sheets
                .backup_files(root, &draft.id, &draft.workflow_id)?,
        );
        files.extend(draft.module_returns.backup_files(root, &draft.id)?);
        if let Some(source) = &draft.source {
            if let Some(crop) = &draft.crop {
                let (size, _) = source.inspect_crop_input(root, &draft.id)?;
                if !crop.rect.fits(size) {
                    return Err("Saved crop is outside its original image.".into());
                }
            } else {
                source.verify(root, &draft.id)?;
            }
            files.extend(
                source
                    .members(&draft.id)
                    .map(|(p, digest, _)| (p, digest.to_owned())),
            );
        }
    }
    Ok(files)
}

pub(crate) fn open_drafts(root: &Path, project: &str) -> R<Vec<Draft>> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    check_project(root, project)?;
    Ok(book.drafts)
}

pub(crate) fn set_stage(root: &Path, project: &str, expected: &Draft, stage: Stage) -> R<Draft> {
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let expected_book = (stage == Stage::Geometry).then(|| book.drafts.clone());
    let draft = book
        .drafts
        .iter_mut()
        .find(|row| *row == expected)
        .ok_or("The selected draft changed while switching stages. Reopen it.")?;
    if draft.stage == Stage::Assembly
        && stage != Stage::Assembly
        && catalog::placement::pending_id(draft).is_some()
    {
        return Err(
            "Review or reject the proposed placements before going back to Geometry.".into(),
        );
    }
    match (draft.stage, stage) {
        (Stage::Images, Stage::Geometry) => {
            catalog::image_roles::readiness::require_geometry(root, project, draft)?;
            if Some(Book::load(root)?.drafts) != expected_book {
                return Err(
                    "The job list changed during verification. Reopen it and try again.".into(),
                );
            }
        }
        (Stage::Geometry, Stage::Geometry | Stage::Images | Stage::Assembly)
        | (Stage::Assembly, Stage::Geometry | Stage::Assembly) => {}
        (Stage::Assembly, _) | (_, Stage::Assembly) => {
            return Err("Use Geometry before entering or leaving Assembly.".into());
        }
        (_, Stage::Geometry) | (Stage::Geometry, _) => {
            return Err("Use the Images stage before entering or leaving Geometry.".into());
        }
        (Stage::Source, Stage::Images) | (Stage::Images, Stage::Source) => {
            return Err(
                "Use the Composition stage before switching between Source and Images.".into(),
            );
        }
        (Stage::Composition | Stage::Images, Stage::Images) => {
            catalog::require_images_catalog(draft)?;
            draft.verify_composition_inputs(root)?;
        }
        (Stage::Source | Stage::Composition, Stage::Composition) => {
            draft.verify_composition_inputs(root)?;
        }
        // Back is navigation only, including recovery when a saved file is damaged.
        (_, Stage::Source) | (Stage::Images, Stage::Composition) => {}
    }
    if draft.stage == stage {
        return Ok(draft.clone());
    }
    draft.stage = stage;
    let saved = draft.clone();
    check_project(root, project)?;
    book.save(root)?;
    Ok(saved)
}

pub(crate) fn attach_local_source(
    root: &Path,
    project: &str,
    expected: &Draft,
    path: &Path,
) -> R<Draft> {
    expected.require_source_stage()?;
    check_project(root, project)?;
    let source = LocalSource::read(path)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let index = book
        .drafts
        .iter()
        .position(|row| row == expected)
        .ok_or("The selected draft changed while choosing the source. Reopen it.")?;
    if let Some(old) = &expected.source {
        old.verify(root, &expected.id)?;
    }
    source.save(root, &expected.id, |source| {
        check_project(root, project)?;
        if expected
            .source
            .as_ref()
            .is_none_or(|old| old.image.sha256 != source.image.sha256)
        {
            book.drafts[index].crop = None;
        }
        book.drafts[index].source = Some(source);
        let saved = book.drafts[index].clone();
        book.save(root)?;
        Ok(saved)
    })
}

pub(crate) fn save_crop(
    root: &Path,
    project: &str,
    expected: &Draft,
    rect: Option<Rect>,
) -> R<Draft> {
    expected.require_source_stage()?;
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let draft = book
        .drafts
        .iter_mut()
        .find(|row| *row == expected)
        .ok_or("The selected draft changed while editing the crop. Reopen it.")?;
    let source = draft
        .source
        .as_ref()
        .ok_or("Attach an image before selecting its crop.")?;
    let (size, _) = source.inspect_crop_input(root, &draft.id)?;
    if rect.is_some_and(|r| !r.fits(size)) {
        return Err("The crop must cover at least 2 × 2 pixels within the original image.".into());
    }
    let next = rect.map(|rect| SourceCrop {
        source_sha256: source.image.sha256.clone(),
        rect,
    });
    if draft.crop == next {
        return Ok(draft.clone());
    }
    draft.crop = next;
    let saved = draft.clone();
    check_project(root, project)?;
    book.save(root)?;
    Ok(saved)
}

pub(crate) struct BriefEdit {
    pub target: String,
    pub include: String,
    pub exclude: String,
    pub dimensions: String,
}

pub(crate) fn save_brief(
    root: &Path,
    project: &str,
    expected: &Draft,
    edit: BriefEdit,
) -> R<Draft> {
    expected.require_source_stage()?;
    let target = edit.target.trim();
    if !valid_text(target, 4000, true) {
        return Err(
            "Enter a target brief (1–4000 characters, no unsupported control characters).".into(),
        );
    }
    let split = |text: &str| {
        text.lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(MAX_BRIEF_LINES + 1)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let inclusions = split(&edit.include);
    let exclusions = split(&edit.exclude);
    if !valid_brief_lines(&inclusions) || !valid_brief_lines(&exclusions) {
        return Err(
            "Include and Exclude each allow up to 256 lines, 500 characters per line.".into(),
        );
    }
    if !valid_dimensions(&edit.dimensions) {
        return Err("Dimensions must be a single line of up to 500 characters.".into());
    }
    save_source_fields(
        root,
        project,
        expected,
        SourceFields {
            name: None,
            target,
            inclusions,
            exclusions,
            dimensions: edit.dimensions,
        },
    )
}

struct SourceFields<'a> {
    name: Option<&'a str>,
    target: &'a str,
    inclusions: Vec<String>,
    exclusions: Vec<String>,
    dimensions: String,
}

fn save_source_fields(
    root: &Path,
    project: &str,
    expected: &Draft,
    fields: SourceFields<'_>,
) -> R<Draft> {
    expected.require_source_stage()?;
    check_project(root, project)?;
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let draft = book
        .drafts
        .iter_mut()
        .find(|row| *row == expected)
        .ok_or("The selected draft changed while editing the brief. Reopen it.")?;
    if let Some(source) = &draft.source {
        source.verify(root, &draft.id)?;
    }
    if let Some(name) = fields.name {
        draft.name = name.to_owned();
    }
    draft.target = fields.target.into();
    draft.inclusions = fields.inclusions;
    draft.exclusions = fields.exclusions;
    draft.dimensions = fields.dimensions;
    let saved = draft.clone();
    if &saved != expected {
        check_project(root, project)?;
        book.save(root)?;
    }
    Ok(saved)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UpdateBrief {
    project_id: String,
    id: String,
    expected_revision: u64,
    name: Option<String>,
    target: Option<String>,
    inclusions: Option<Vec<String>>,
    exclusions: Option<Vec<String>>,
    dimensions: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UpdateCrop {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_source_sha256: String,
    source_crop: Option<Rect>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AttachGallery {
    project_id: String,
    id: String,
    expected_revision: u64,
    source_gallery: ExplicitGallerySource,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UpdateStage {
    project_id: String,
    id: String,
    expected_revision: u64,
    expected_stage: Stage,
    stage: Stage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExplicitGallerySource {
    concept_id: String,
    concept_revision: u64,
    image_sha256: String,
    replace_source_sha256: Option<String>,
}

fn draft_for_source_update<'a>(
    book: &'a Book,
    project: &str,
    id: &str,
    expected_revision: u64,
) -> R<&'a Draft> {
    let draft = draft_for_update(book, project, id, expected_revision)?;
    draft.require_source_stage()?;
    Ok(draft)
}

fn draft_for_update<'a>(
    book: &'a Book,
    project: &str,
    id: &str,
    expected_revision: u64,
) -> R<&'a Draft> {
    let draft = book.drafts.iter().find(|row| row.id == id).ok_or_else(|| {
        if book.archived_drafts.iter().any(|row| row.draft.id == id) {
            archive::RESTORE_FIRST
        } else {
            "Asset Studio draft not found in this project."
        }
    })?;
    if expected_revision != catalog::revision(draft, project, b"job") {
        return Err("The draft changed. Read the current job revision and retry.".into());
    }
    Ok(draft)
}

pub(crate) fn update_stage(root: &Path, project: &str, req: UpdateStage) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if !matches!(
        (req.expected_stage, req.stage),
        (Stage::Source, Stage::Composition)
            | (Stage::Composition, Stage::Source | Stage::Images)
            | (Stage::Images, Stage::Composition | Stage::Geometry)
            | (Stage::Geometry, Stage::Images | Stage::Assembly)
            | (Stage::Assembly, Stage::Geometry)
    ) {
        return Err("Choose an adjacent Asset Studio stage. No stages can be skipped.".into());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = draft_for_update(&book, project, &req.id, req.expected_revision)?;
    if draft.stage != req.expected_stage {
        return Err("The saved stage changed. Read the current draft and retry.".into());
    }
    let saved = set_stage(root, project, draft, req.stage)?;
    Ok(saved.detail(project))
}

pub(crate) fn attach_gallery(root: &Path, project: &str, req: AttachGallery) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    check_project(root, project)?;
    let before = Book::load(root)?;
    let expected = draft_for_source_update(&before, project, &req.id, req.expected_revision)?;
    let input = req.source_gallery;
    match (&expected.source, input.replace_source_sha256.as_deref()) {
        (None, None) => {}
        (Some(_), None) => {
            return Err("This draft already has a source. No source was replaced.".into());
        }
        (Some(old), Some(digest)) if old.image.sha256 == digest => {
            if expected.catalog.is_some()
                || expected.accepted_catalog.is_some()
                || planner_link::owns_job(&before.planner_links, &req.id)
            {
                return Err("Replace this linked or catalogued source in the native Source editor.".into());
            }
        }
        _ => return Err("Pass the exact current sourceArtifactId as replaceSourceSha256.".into()),
    }
    let ((_gallery, source), reads) = projects::capture_project_reads(root, || {
        let (lease, reference) = crate::gallery::Gallery::locked_source(
            root,
            &input.concept_id,
            input.concept_revision,
            &input.image_sha256,
        )?;
        let source = LocalSource::from_gallery(root, &reference)?;
        Ok((lease, source))
    })?;
    let _book = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let current = draft_for_source_update(&book, project, &req.id, req.expected_revision)?;
    if current != expected || book.planner_links != before.planner_links {
        return Err("The selected draft or its Planner link changed. Reopen it.".into());
    }
    if let Some(old) = &current.source {
        old.verify(root, &req.id)?;
    }
    reads.recheck(root)?;
    source.save(root, &req.id, |installed| {
        check_project(root, project)?;
        reads.recheck(root)?;
        if Book::load(root)? != book {
            return Err("Asset Studio drafts changed. Choose the source again.".into());
        }
        let draft = book
            .drafts
            .iter_mut()
            .find(|row| row.id == req.id)
            .ok_or("The selected draft no longer exists.")?;
        if draft.source.as_ref().is_some_and(|old| old.image.sha256 != installed.image.sha256) {
            draft.crop = None;
        }
        draft.source = Some(installed);
        let detail = draft.detail(project);
        book.save(root)?;
        Ok(detail)
    })
}

pub(crate) fn update_crop(root: &Path, project: &str, req: UpdateCrop) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = draft_for_source_update(&book, project, &req.id, req.expected_revision)?;
    if !crate::characters::valid_digest(&req.expected_source_sha256)
        || !draft
            .source
            .as_ref()
            .is_some_and(|s| s.image.sha256 == req.expected_source_sha256)
    {
        return Err("Pass the exact current job sourceArtifactId as expectedSourceSha256.".into());
    }
    Ok(save_crop(root, project, draft, req.source_crop)?.detail(project))
}

pub(crate) fn update_brief(root: &Path, project: &str, req: UpdateBrief) -> R<Value> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    if req.name.is_none()
        && req.target.is_none()
        && req.inclusions.is_none()
        && req.exclusions.is_none()
        && req.dimensions.is_none()
    {
        return Err("Pass at least one editable Source brief field.".into());
    }
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = draft_for_source_update(&book, project, &req.id, req.expected_revision)?;
    let fields = SourceFields {
        name: req.name.as_deref().map(str::trim),
        target: req
            .target
            .as_deref()
            .map(str::trim)
            .unwrap_or(&draft.target),
        inclusions: req.inclusions.unwrap_or_else(|| draft.inclusions.clone()),
        exclusions: req.exclusions.unwrap_or_else(|| draft.exclusions.clone()),
        dimensions: req.dimensions.unwrap_or_else(|| draft.dimensions.clone()),
    };
    if fields.name.is_some_and(|s| !valid_text(s, 240, false))
        || !valid_text(fields.target, 4000, true)
        || !valid_brief_lines(&fields.inclusions)
        || !valid_brief_lines(&fields.exclusions)
        || !valid_dimensions(&fields.dimensions)
    {
        return Err(
            "Provide a valid name, target, dimensions or single-line brief entries.".into(),
        );
    }
    let saved = save_source_fields(root, project, draft, fields)?;
    Ok(saved.detail(project))
}

struct LocalSource {
    source: Source,
    original: Vec<u8>,
    preview: Vec<u8>,
}

impl LocalSource {
    fn read(path: &Path) -> R<Self> {
        let (image, original, preview) = crate::gallery::snapshot_local_image(path)?;
        Self::new(image, original, preview, None)
    }

    fn from_gallery(root: &Path, reference: &crate::gallery::AssetReference) -> R<Self> {
        let (image, original, preview) = crate::gallery::snapshot_managed_image(root, reference)?;
        Self::new(
            image,
            original,
            preview,
            Some(GalleryOrigin {
                concept_id: reference.concept_id.clone(),
                concept_name: reference.concept_name.clone(),
                concept_revision: reference.concept_revision,
            }),
        )
    }

    fn new(
        image: crate::gallery::Image,
        original: Vec<u8>,
        preview: Vec<u8>,
        gallery: Option<GalleryOrigin>,
    ) -> R<Self> {
        let source = Source {
            image,
            preview_sha256: format!("{:x}", Sha256::digest(&preview)),
            gallery,
        };
        if !source.valid() {
            return Err("Choose a PNG, JPEG or WebP source image.".into());
        }
        Ok(Self {
            source,
            original,
            preview,
        })
    }

    /// The caller holds the book lease. No job references staged bytes until
    /// the package verifies and the caller atomically writes the new index.
    fn save<T>(self, root: &Path, id: &str, commit: impl FnOnce(Source) -> R<T>) -> R<T> {
        let Self {
            source,
            original,
            preview,
        } = self;
        let relative = source.home(id);
        let parent = relative.parent().ok_or("Missing source folder.")?;
        let mut created_store = false;
        for dir in [Path::new(SOURCES), parent] {
            match projects::checked(root, dir)? {
                Some(m) if m.is_dir() => (),
                None => {
                    fs::create_dir(root.join(dir)).map_err(|_| "Cannot create source folder.")?;
                    created_store |= dir == Path::new(SOURCES);
                }
                _ => return Err("Invalid Asset Studio source folder.".into()),
            }
        }
        let mut published = None;
        if projects::checked(root, &relative)?.is_none() {
            // Temporary folders never enter the backup manifest; publish uses a
            // directory rename so a PNG thumbnail cannot precede its original.
            let staged = tempfile::Builder::new()
                .prefix(".source-")
                .tempdir_in(root.join(parent))
                .map_err(|_| "Cannot stage source bytes.")?;
            for (name, bytes) in [
                (format!("original.{}", source.image.extension), original),
                ("preview.png".into(), preview),
            ] {
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(staged.path().join(name))
                    .map_err(|_| "Cannot stage source file.")?;
                f.write_all(&bytes)
                    .and_then(|_| f.sync_all())
                    .map_err(|_| "Cannot write source file.")?;
            }
            projects::sync_dir(staged.path());
            let target = root.join(&relative);
            fs::rename(staged.path(), &target).map_err(|_| "Cannot publish the saved source.")?;
            let _ = staged.keep();
            projects::sync_dir(&root.join(parent));
            projects::sync_dir(&root.join(SOURCES));
            projects::sync_dir(root);
            published = Some(target);
        }
        let result = source.verify(root, id).and_then(|_| commit(source));
        if result.is_err()
            && let Some(path) = published
        {
            let _ = fs::remove_dir_all(path);
            let _ = fs::remove_dir(root.join(parent));
            if created_store {
                let _ = fs::remove_dir(root.join(SOURCES));
            }
        }
        result
    }
}

pub(crate) fn create(root: &Path, project: &str, req: Create) -> R<Value> {
    create_draft(root, project, req, None).map(|draft| draft.detail(project))
}

pub(crate) fn create_with_local_source(
    root: &Path,
    project: &str,
    name: String,
    target: String,
    mode: Mode,
    image_generation_mode: ImageMode,
    path: &Path,
) -> R<Draft> {
    create_draft(
        root,
        project,
        Create {
            project_id: project.into(),
            name,
            target,
            mode,
            image_generation_mode,
        },
        Some(JobSource::Local(path)),
    )
}

pub(crate) fn create_with_gallery_source(
    root: &Path,
    project: &str,
    name: String,
    target: String,
    mode: Mode,
    image_generation_mode: ImageMode,
    selection: &GallerySelection,
) -> R<Draft> {
    create_draft(
        root,
        project,
        Create {
            project_id: project.into(),
            name,
            target,
            mode,
            image_generation_mode,
        },
        Some(JobSource::Gallery(selection)),
    )
}

enum JobSource<'a> {
    Local(&'a Path),
    Gallery(&'a GallerySelection),
}

fn create_draft(root: &Path, project: &str, req: Create, input: Option<JobSource<'_>>) -> R<Draft> {
    if req.project_id != project {
        return Err("The requested project does not match this session.".into());
    }
    let name = req.name.trim();
    let target = req.target.trim();
    if !valid_text(name, 240, false) || !valid_text(target, 4000, true) {
        return Err(
            "Enter a name (1–240 characters) and a target brief (1–4000 characters).".into(),
        );
    }
    check_project(root, project)?;
    let (source, _gallery_lease) = match input {
        None => (None, None),
        Some(JobSource::Local(path)) => (Some(LocalSource::read(path)?), None),
        Some(JobSource::Gallery(selection)) => {
            if selection.project != project {
                return Err("The Gallery selection belongs to a different project.".into());
            }
            let expected = &selection.reference;
            let (lease, fresh) = crate::gallery::Gallery::locked_source(
                root,
                &expected.concept_id,
                expected.concept_revision,
                &expected.image.sha256,
            )?;
            if &fresh != expected {
                return Err(
                    "The selected Gallery frame changed. Open it again from Gallery.".into(),
                );
            }
            (Some(LocalSource::from_gallery(root, &fresh)?), Some(lease))
        }
    };
    let _lease = projects::lease(root, LOCK)
        .map_err(|_| "Cannot lock Asset Studio drafts; retry after the other edit.")?;
    check_project(root, project)?;
    let mut book = Book::load(root)?;
    let draft = allocate_draft(root, &book, &req)?;
    let id = draft.id.clone();
    let save = |source| {
        check_project(root, project)?;
        let draft = Draft { source, ..draft };
        book.drafts.push(draft.clone());
        book.save(root)?;
        Ok(draft)
    };
    match source {
        Some(source) => source.save(root, &id, |image| save(Some(image))),
        None => save(None),
    }
}

/// Allocate the same Source-stage record for manual and linked creation.
/// The caller owns the Book lease, verifies admission and publishes it.
fn allocate_draft(root: &Path, book: &Book, req: &Create) -> R<Draft> {
    if book.owned_drafts().count() >= MAX_JOBS {
        return Err("Asset Studio draft limit reached for this project.".into());
    }
    let token = tempfile::Builder::new()
        .prefix(JOB)
        .rand_bytes(12)
        .tempfile_in(root)
        .map_err(|_| "Cannot allocate an Asset Studio job ID.")?;
    let id = token
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| valid_id(s) && !book.owned_drafts().any(|d| d.id == *s))
        .ok_or("Cannot allocate a unique Asset Studio job ID.")?;
    let workflow_id = format!("{WORKFLOW}{}", &id[JOB.len()..]);
    Ok(Draft {
        id: id.into(),
        workflow_id,
        name: req.name.trim().into(),
        mode: req.mode,
        target: req.target.trim().into(),
        stage: Stage::Source,
        lifecycle_generation: 0,
        inclusions: vec![],
        exclusions: vec![],
        dimensions: String::new(),
        image_generation_mode: req.image_generation_mode,
        source: None,
        crop: None,
        reference_plan: Default::default(),
        catalog: None,
        accepted_catalog: None,
        catalog_review_sequence: None,
        depth_enabled: None,
        manual_color_prompts: Default::default(),
        manual_depth_prompts: Default::default(),
        color_candidates: Default::default(),
        depth_candidates: Default::default(),
        shared_sheets: Default::default(),
        shared_sources: Default::default(),
        shared_geometry_returns: Default::default(),
        shared_material_returns: Default::default(),
        module_returns: Default::default(),
        unique_module_copies: Default::default(),
        foliage_cards: Default::default(),
        scenes: Default::default(),
    })
}

pub(crate) fn get(root: &Path, project: &str, id: &str) -> R<Value> {
    get_detail(root, project, id, None)
}

pub(crate) fn get_detail(
    root: &Path,
    project: &str,
    id: &str,
    prompt_target: Option<catalog::image_roles::saved_prompt::PromptTarget>,
) -> R<Value> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let draft = book.drafts.iter().find(|row| row.id == id).ok_or_else(|| {
        if book.archived_drafts.iter().any(|row| row.draft.id == id) {
            archive::RESTORE_FIRST
        } else {
            "Asset Studio draft not found in this project."
        }
    })?;
    let prompt_status = if let Some(target) = prompt_target {
        Some(catalog::image_roles::saved_prompt::status_mcp(
            root, project, draft, target,
        )?)
    } else if draft.stage != Stage::Source {
        if draft.stage == Stage::Images {
            catalog::require_images_catalog(draft)?;
        }
        draft.verify_composition_inputs(root)?;
        None
    } else {
        if let Some(source) = &draft.source {
            source.verify(root, &draft.id)?;
        }
        reference_plan::verify_current(root, draft)?;
        None
    };
    let mut detail = draft.detail(project);
    if matches!(draft.stage, Stage::Geometry | Stage::Assembly) {
        let ids = catalog::image_roles::photo_export::recorded_ids(root, project, draft);
        detail["workflow"]["photoExport"] = ids.first().map_or(
            Value::Null,
            |id| json!({"operationId":id, "verified":false}),
        );
        detail["workflow"]["photoExportHistory"] = json!(ids);
    }
    // A held read must not return an archived or restored older generation.
    if !Book::load(root)?.drafts.contains(draft) {
        return Err("The asset job or workflow changed. Read asset_job_get again.".into());
    }
    if let Some(status) = prompt_status {
        detail["workflow"]["manualImagePrompt"] = status;
    }
    check_project(root, project)?;
    Ok(detail)
}

pub(crate) fn list(
    root: &Path,
    project: &str,
    mode: Mode,
    query: &str,
    offset: usize,
    limit: usize,
) -> R<Value> {
    check_project(root, project)?;
    let book = Book::load(root)?;
    let mut rows = book
        .drafts
        .iter()
        .filter(|d| {
            d.mode == mode
                && (query.is_empty()
                    || d.name.to_lowercase().contains(query)
                    || d.id.to_lowercase().contains(query))
        })
        .skip(offset);
    let jobs: Vec<_> = rows
        .by_ref()
        .take(limit)
        .map(|d| {
            json!({
                "id":d.id,"workflowId":d.workflow_id,"name":d.name,"mode":d.mode,
                "imageGenerationMode":d.image_generation_mode,"stage":d.stage
            })
        })
        .collect();
    let next = rows.next().map(|_| offset + jobs.len());
    check_project(root, project)?;
    Ok(json!({
        "contract":CONTRACT,"projectId":project,"mode":mode,"jobs":jobs,
        "pagination":{"offset":offset,"limit":limit,"nextOffset":next}
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_writes_are_exact_original_scoped_and_compare_prior_selection() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Crop project").unwrap();
        let root = &project.root;
        let pid = &project.info.id;
        let old = temp.path().join("Old.png");
        let replacement = temp.path().join("New.png");
        image::RgbImage::from_pixel(1200, 600, image::Rgb([123, 32, 90]))
            .save(&old)
            .unwrap();
        image::RgbImage::from_pixel(1200, 600, image::Rgb([12, 118, 190]))
            .save(&replacement)
            .unwrap();
        let make = |name| {
            create_with_local_source(
                root,
                pid,
                name,
                "Crop test".into(),
                Mode::Composite,
                ImageMode::Manual,
                &old,
            )
            .unwrap()
        };
        let initial = make("First".into());
        let neighbor = make("Second".into());
        let a = Rect {
            x: 200,
            y: 100,
            width: 400,
            height: 200,
        };
        let b = Rect {
            x: 130,
            y: 270,
            width: 210,
            height: 180,
        };
        let first = save_crop(root, pid, &initial, Some(a)).unwrap();
        let newest = save_crop(root, pid, &first, Some(b)).unwrap();
        for stale in [None, Some(a)] {
            assert!(
                save_crop(root, pid, &first, stale)
                    .err()
                    .unwrap()
                    .contains("changed")
            );
        }
        let invalid = Rect { x: u32::MAX, ..a };
        assert!(save_crop(root, pid, &newest, Some(invalid)).is_err());
        assert!(save_crop(root, pid, &newest, Some(Rect { x: 801, ..a })).is_err());
        assert_eq!(
            get(root, pid, &initial.id).unwrap()["job"]["sourceCrop"],
            json!(b)
        );
        assert_eq!(
            get(root, pid, &neighbor.id).unwrap()["job"]["sourceCrop"],
            Value::Null
        );
        let source = newest.source.as_ref().unwrap();
        let [original, preview] = source.members(&newest.id).map(|(p, _, _)| root.join(p));
        let original_bytes = fs::read(&original).unwrap();
        let preview_bytes = fs::read(&preview).unwrap();
        fs::write(&preview, b"changed").unwrap();
        assert!(save_crop(root, pid, &newest, None).is_err());
        fs::write(&preview, &preview_bytes).unwrap();
        fs::write(&original, b"changed").unwrap();
        assert!(save_crop(root, pid, &newest, Some(a)).is_err());
        fs::write(&original, &original_bytes).unwrap();
        let snapshot = library.backup(&project, None).unwrap();
        let restored = library.restore(&snapshot).unwrap();
        let drawer = open_drafts(&restored.root, &restored.info.id).unwrap();
        assert!(drawer.contains(&newest) && drawer.contains(&neighbor));
        assert_eq!(
            get(&restored.root, &restored.info.id, &initial.id).unwrap()["job"]["sourceCrop"],
            json!(b)
        );
        assert_eq!(fs::read(&original).unwrap(), fs::read(&old).unwrap());
        assert_eq!(fs::read(&preview).unwrap(), preview_bytes);
        let same = attach_local_source(root, pid, &newest, &old).unwrap();
        assert_eq!(same.crop, newest.crop);
        let new = attach_local_source(root, pid, &same, &replacement).unwrap();
        assert_ne!(new.source, same.source);
        assert!(new.crop.is_none());
        let selected = save_crop(root, pid, &new, Some(a)).unwrap();
        let cleared = save_crop(root, pid, &selected, None).unwrap();
        assert!(cleared.crop.is_none());
        assert_eq!(cleared.source, new.source);
        assert_eq!(fs::read(&original).unwrap(), original_bytes);
    }

    #[test]
    fn brief_save_checks_old_record_and_keeps_reference_crop_and_sibling() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Brief").unwrap();
        let root = &project.root;
        let pid = &project.info.id;
        let input = temp.path().join("Original.png");
        image::RgbImage::from_pixel(20, 12, image::Rgb([14, 85, 180]))
            .save(&input)
            .unwrap();
        let draft = create_with_local_source(
            root,
            pid,
            "Study".into(),
            "Before".into(),
            Mode::PropSet,
            ImageMode::Manual,
            &input,
        )
        .unwrap();
        let other = create_with_local_source(
            root,
            pid,
            "Study".into(),
            "Unrelated".into(),
            Mode::Composite,
            ImageMode::Manual,
            &input,
        )
        .unwrap();
        let crop = Rect {
            x: 2,
            y: 3,
            width: 7,
            height: 8,
        };
        let older = save_crop(root, pid, &draft, Some(crop)).unwrap();
        let [original, preview] = older
            .source
            .as_ref()
            .unwrap()
            .members(&older.id)
            .map(|(p, _, _)| root.join(p));
        let original_bytes = fs::read(&original).unwrap();
        let preview_bytes = fs::read(&preview).unwrap();
        let edit = || BriefEdit {
            target: "  Крыша дома; сохранить наклон и свес.\nДва ската.  ".into(),
            include: "Конёк\r\n\r\n  Два ската  ".into(),
            exclude: "Забор\nДерево".into(),
            dimensions: "свес примерно 0,35 м".into(),
        };
        let saved = save_brief(root, pid, &older, edit()).unwrap();
        let saved_index = fs::read(root.join(INDEX)).unwrap();
        assert_eq!(saved.crop, older.crop);
        assert_eq!(saved.source, older.source);
        assert_eq!(saved.inclusions, ["Конёк", "Два ската"]);
        assert_eq!(saved.exclusions, ["Забор", "Дерево"]);
        assert_eq!(saved.dimensions, "свес примерно 0,35 м");
        assert_eq!(save_brief(root, pid, &saved, edit()).unwrap(), saved);
        let stale_edit = BriefEdit {
            target: "Never written".into(),
            include: "Old rule".into(),
            exclude: "Old exclusion".into(),
            dimensions: "Old measure".into(),
        };
        assert!(
            save_brief(root, pid, &older, stale_edit)
                .unwrap_err()
                .contains("changed")
        );
        assert!(save_crop(root, pid, &older, None).is_err());
        for malformed in [
            BriefEdit {
                target: " \r\n ".into(),
                ..edit()
            },
            BriefEdit {
                target: "x".repeat(4001),
                ..edit()
            },
            BriefEdit {
                include: "x\n".repeat(257),
                ..edit()
            },
            BriefEdit {
                exclude: "я".repeat(501),
                ..edit()
            },
            BriefEdit {
                include: "x\0y".into(),
                ..edit()
            },
            BriefEdit {
                dimensions: "0.35\nm".into(),
                ..edit()
            },
            BriefEdit {
                dimensions: "x".repeat(501),
                ..edit()
            },
        ] {
            assert!(save_brief(root, pid, &saved, malformed).is_err());
        }
        fs::write(&preview, b"tampered").unwrap();
        assert!(save_brief(root, pid, &saved, edit()).is_err());
        fs::write(&preview, &preview_bytes).unwrap();
        assert_eq!(fs::read(root.join(INDEX)).unwrap(), saved_index);
        assert_eq!(fs::read(original).unwrap(), original_bytes);
        let rows = open_drafts(root, pid).unwrap();
        assert!(rows.contains(&saved) && rows.contains(&other));
        let snapshot = library.backup(&project, None).unwrap();
        let restored = library.restore(&snapshot).unwrap();
        let detail = get(&restored.root, &restored.info.id, &older.id).unwrap();
        assert_eq!(detail["job"]["inclusions"], json!(["Конёк", "Два ската"]));
        assert_eq!(detail["job"]["sourceCrop"], json!(crop));
        assert_eq!(detail["job"]["dimensions"], "свес примерно 0,35 м");
        assert!(!detail["startsGeneration"].as_bool().unwrap());
        assert_eq!(detail["job"]["stage"], "source");
    }

    #[test]
    fn legacy_draft_without_brief_fields_can_be_edited_and_reopened() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Legacy").unwrap();
        let root = &project.root;
        let pid = &project.info.id;
        let id = "asset-studio-job-Legacy123456";
        let document = json!({"format":1,"drafts":[{"id":id,
            "workflowId":"asset-studio-workflow-Legacy123456","name":"Old draft",
            "mode":"composite","imageGenerationMode":"manual","target":"Old target"}]});
        fs::write(root.join(INDEX), serde_json::to_vec(&document).unwrap()).unwrap();
        let old = open_drafts(root, pid).unwrap().pop().unwrap();
        assert!(
            old.inclusions.is_empty() && old.exclusions.is_empty() && old.dimensions.is_empty()
        );
        save_brief(
            root,
            pid,
            &old,
            BriefEdit {
                target: "  New target  ".into(),
                include: "One\r\n\r\n  Two ".into(),
                exclude: String::new(),
                dimensions: " approximately 0.35 m ".into(),
            },
        )
        .unwrap();
        let detail = get(root, pid, id).unwrap();
        assert_eq!(detail["job"]["target"], "New target");
        assert_eq!(detail["job"]["inclusions"], json!(["One", "Two"]));
        assert_eq!(detail["job"]["exclusions"], json!([]));
        assert_eq!(detail["job"]["dimensions"], " approximately 0.35 m ");
        assert_eq!(detail["job"]["source"], Value::Null);
    }

    #[test]
    fn gallery_selection_rejects_swapped_thumbnail_and_survives_detachment() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Gallery").unwrap();
        let foreign = library.create("Other").unwrap();
        let root = &project.root;
        let pid = &project.info.id;
        let a = temp.path().join("First frame.png");
        let b = temp.path().join("Selected frame.png");
        image::RgbImage::from_pixel(20, 12, image::Rgb([240, 33, 13]))
            .save(&a)
            .unwrap();
        image::RgbImage::from_pixel(20, 12, image::Rgb([14, 85, 180]))
            .save(&b)
            .unwrap();
        let (book, concept) = crate::gallery::Gallery::open(root)
            .unwrap()
            .import(
                root,
                None,
                &[a, b.clone()],
                Some("Gateway"),
                Some("Keep each column intact."),
            )
            .unwrap();
        let card = book.get(&concept).unwrap();
        let selected = &card.images[1];
        let pin = || select_gallery_source(root, pid, &concept, card.revision, &selected.sha256);
        let create = |selection: &GallerySelection| {
            create_with_gallery_source(
                root,
                pid,
                "Gate".into(),
                "Match the design.".into(),
                Mode::PropSet,
                ImageMode::Manual,
                selection,
            )
        };
        let thumb = selected.thumb(root);
        let cached = fs::read(&thumb).unwrap();
        let original = selected.path(root);
        let original_bytes = fs::read(&original).unwrap();
        let wrong_thumb = fs::read(card.images[0].thumb(root)).unwrap();
        fs::write(&thumb, &wrong_thumb).unwrap();
        assert!(pin().err().unwrap().contains("preview does not match"));
        assert!(!root.join(INDEX).exists());
        assert!(!root.join(SOURCES).exists());
        fs::write(&thumb, &cached).unwrap();
        let (selection, preview) = pin().unwrap();
        assert_eq!(preview, cached);
        assert!(
            create_with_gallery_source(
                &foreign.root,
                &foreign.info.id,
                "Foreign".into(),
                "Mismatch.".into(),
                Mode::Composite,
                ImageMode::Codex,
                &selection
            )
            .is_err()
        );
        assert!(!foreign.root.join(INDEX).exists());
        fs::write(&thumb, &wrong_thumb).unwrap();
        assert!(create(&selection).err().unwrap().contains("changed"));
        fs::write(&thumb, &cached).unwrap();
        fs::write(&original, &wrong_thumb).unwrap();
        assert!(create(&selection).err().unwrap().contains("SHA-256"));
        fs::write(&original, &original_bytes).unwrap();
        assert!(!root.join(INDEX).exists());
        let job = create(&selection).unwrap();
        let source = job.source.as_ref().unwrap();
        assert_eq!(&source.image, selected);
        assert_eq!(source.gallery.as_ref().unwrap().concept_id, concept);
        assert_eq!(
            source.gallery.as_ref().unwrap().concept_revision,
            card.revision
        );
        assert_eq!(fs::read(source.preview(root, &job.id)).unwrap(), cached);
        assert_eq!(
            fs::read(root.join(&source.members(&job.id)[0].0)).unwrap(),
            original_bytes
        );
        let result = get(root, pid, &job.id).unwrap();
        assert_eq!(result["job"]["stage"], "source");
        assert_eq!(result["job"]["catalogStatus"], "idle");
        assert_eq!(result["startsGeneration"], false);
        book.remove_image(root, &concept, &selected.sha256).unwrap();
        fs::remove_file(original).unwrap();
        fs::remove_file(thumb).unwrap();
        assert!(pin().is_err());
        assert!(create(&selection).is_err());
        assert_eq!(open_drafts(root, pid).unwrap(), vec![job.clone()]);
        source.verify(root, &job.id).unwrap();
        let backup = library.backup(&project, None).unwrap();
        let restored = library.restore(&backup).unwrap();
        assert_eq!(
            open_drafts(&restored.root, &restored.info.id).unwrap(),
            vec![job.clone()]
        );
        source.verify(&restored.root, &job.id).unwrap();
    }

    #[test]
    fn new_jobs_commit_only_with_verified_job_owned_source() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Studio").unwrap();
        let root = &project.root;
        let pid = &project.info.id;
        let picked = temp.path().join("Reference.png");
        let bad = temp.path().join("Broken.png");
        let missing = temp.path().join("Missing.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([14, 44, 255]))
            .save(&picked)
            .unwrap();
        fs::write(&bad, b"not an image").unwrap();
        let make = |name: &str, target: &str, mode, image_mode, path: &Path| {
            create_with_local_source(
                root,
                pid,
                name.into(),
                target.into(),
                mode,
                image_mode,
                path,
            )
        };
        for (name, target, path) in [
            ("", "Target", picked.as_path()),
            ("Name", "   ", picked.as_path()),
            ("Name", "Target", bad.as_path()),
            ("Name", "Target", missing.as_path()),
        ] {
            assert!(make(name, target, Mode::Composite, ImageMode::Codex, path).is_err());
            assert!(!root.join(INDEX).exists());
            assert!(!root.join(SOURCES).exists());
        }

        let composite = make(
            "Gate",
            "Match the silhouette.\nKeep the gate separate.",
            Mode::Composite,
            ImageMode::Manual,
            &picked,
        )
        .unwrap();
        let prop = make(
            "Gate",
            "Create separate props.",
            Mode::PropSet,
            ImageMode::Codex,
            &picked,
        )
        .unwrap();
        assert_ne!(composite.id, prop.id);
        for (job, image_mode) in [(&composite, "manual"), (&prop, "codex")] {
            let opened = get(root, pid, &job.id).unwrap();
            assert_eq!(opened["sourceReady"], true);
            assert_eq!(opened["startsGeneration"], false);
            assert_eq!(opened["job"]["imageGenerationMode"], image_mode);
            assert_eq!(opened["job"]["stage"], "source");
            assert_eq!(opened["job"]["catalogStatus"], "idle");
            assert_eq!(opened["workflow"]["items"], json!([]));
            let source = job.source.as_ref().unwrap();
            source.verify(root, &job.id).unwrap();
            let original = source.members(&job.id)[0].0.clone();
            assert_eq!(
                fs::read(root.join(original)).unwrap(),
                fs::read(&picked).unwrap()
            );
        }
        let before = open_drafts(root, pid).unwrap();
        assert!(make("Broken", "Target", Mode::Composite, ImageMode::Manual, &bad).is_err());
        assert_eq!(open_drafts(root, pid).unwrap(), before);
        let orphan = format!("{JOB}aabbcc112233");
        let lease = projects::lease(root, LOCK).unwrap();
        let rejected = LocalSource::read(&picked)
            .unwrap()
            .save(root, &orphan, |_| {
                Err::<(), String>("simulated index write failure".into())
            });
        assert!(rejected.is_err());
        assert!(!root.join(SOURCES).join(orphan).exists());
        drop(lease);
        assert_eq!(open_drafts(root, pid).unwrap(), before);

        let backup = library.backup(&project, None).unwrap();
        fs::remove_file(picked).unwrap();
        let restored = library.restore(&backup).unwrap();
        let mut after = open_drafts(&restored.root, &restored.info.id).unwrap();
        after.sort_by(|a, b| a.id.cmp(&b.id));
        let mut before = before;
        before.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(after, before);
        for job in after {
            job.source.unwrap().verify(&restored.root, &job.id).unwrap();
        }
    }

    #[test]
    fn backup_preserves_the_draft_in_an_independent_project() {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let original = library.create("Original").unwrap();
        let made = create(
            &original.root,
            &original.info.id,
            Create {
                project_id: original.info.id.clone(),
                mode: Mode::Composite,
                image_generation_mode: ImageMode::Manual,
                name: "Courtyard".into(),
                target: "Keep door and columns separate.".into(),
            },
        )
        .unwrap();
        let id = made["job"]["id"].as_str().unwrap();
        let snapshot = library.backup(&original, None).unwrap();
        let restored = library.restore(&snapshot).unwrap();
        assert_ne!(original.info.id, restored.info.id);
        let reopened = get(&restored.root, &restored.info.id, id).unwrap();
        let mut copied = reopened.clone();
        for key in ["job", "workflow"] {
            assert_ne!(copied[key]["revision"], made[key]["revision"]);
            copied[key]["revision"] = made[key]["revision"].clone();
            assert_eq!(copied[key], made[key]);
        }
        assert_eq!(reopened["projectId"], restored.info.id);
        assert!(get(&restored.root, &original.info.id, id).is_err());
        assert_eq!(get(&original.root, &original.info.id, id).unwrap(), made);
        assert!(!original.root.join("assets.json").exists());
    }
    #[test]
    fn local_source_is_private_to_the_exact_draft_and_survives_backup() {
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Source job").unwrap();
        let another = lib.create("Foreign").unwrap();
        let (root, pid) = (&project.root, &project.info.id);
        let create_draft = || {
            create(
                root,
                pid,
                Create {
                    project_id: pid.clone(),
                    mode: Mode::PropSet,
                    image_generation_mode: ImageMode::Manual,
                    name: "Prop references".into(),
                    target: "Independent parts".into(),
                },
            )
            .unwrap()
        };
        create_draft();
        create_draft();
        let drafts = open_drafts(root, pid).unwrap();
        let (d, other) = (&drafts[0], &drafts[1]);
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let path = a.join("Same.png");
        let another_path = b.join("Same.png");
        for (f, color) in [(&path, [88u8, 24, 32]), (&another_path, [26u8, 114, 51])] {
            image::RgbImage::from_pixel(8, 8, image::Rgb(color))
                .save(f)
                .unwrap();
        }
        let corrupt = b.join("bad.png");
        fs::write(&corrupt, b"not an image").unwrap();
        let source_bytes = fs::read(&path).unwrap();
        assert!(attach_local_source(&another.root, &another.info.id, d, &path).is_err());
        assert!(attach_local_source(root, pid, d, &corrupt).is_err());
        assert_eq!(open_drafts(root, pid).unwrap(), drafts);
        let saved = attach_local_source(root, pid, d, &path).unwrap();
        let source = saved.source.as_ref().unwrap();
        assert_eq!(
            source.image.sha256,
            format!("{:x}", Sha256::digest(&source_bytes))
        );
        assert_eq!(fs::read(&path).unwrap(), source_bytes);
        assert!(source.preview(root, &d.id).is_file());
        assert!(attach_local_source(root, pid, d, &another_path).is_err());
        assert!(attach_local_source(root, pid, &saved, &corrupt).is_err());
        assert_eq!(open_drafts(root, pid).unwrap()[1], *other);
        let details = get(root, pid, &d.id).unwrap();
        assert_eq!(details["job"]["stage"], "source");
        assert_eq!(details["workflow"]["catalogProposal"], Value::Null);
        assert_eq!(details["sourceReady"], true);

        // A later rename/deletion of the picked source cannot affect the draft.
        fs::remove_file(&path).unwrap();
        let backup = lib.backup(&project, None).unwrap();
        let restored = lib.restore(&backup).unwrap();
        let rewritten = get(&restored.root, &restored.info.id, &d.id).unwrap();
        assert_ne!(rewritten["job"]["revision"], details["job"]["revision"]);
        let mut same_job = rewritten["job"].clone();
        same_job["revision"] = details["job"]["revision"].clone();
        assert_eq!(same_job, details["job"]);
        assert_eq!(
            fs::read(restored.root.join(&source.members(&d.id)[0].0)).unwrap(),
            source_bytes
        );
        let replaced = attach_local_source(root, pid, &saved, &another_path).unwrap();
        assert_eq!(
            replaced.source.as_ref().unwrap().image.name,
            source.image.name
        );
        assert_ne!(
            replaced.source.as_ref().unwrap().image.sha256,
            source.image.sha256
        );
        let file = replaced.source.as_ref().unwrap().preview(root, &d.id);
        fs::write(file, b"tampered PNG").unwrap();
        assert!(get(root, pid, &d.id).is_err());
        assert!(lib.backup(&project, None).is_err());
        assert_eq!(
            get(&restored.root, &restored.info.id, &d.id).unwrap(),
            rewritten
        );
    }
}
