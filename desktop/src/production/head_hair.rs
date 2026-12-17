//! The Character's explicit hair treatment is a Head Color prompt setting,
//! not an image review or a mutation of the saved Source reference plan.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum HeadHairMode {
    Simplified,
    ReferenceFaithful,
}

impl HeadHairMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Simplified => "Simplified hair",
            Self::ReferenceFaithful => "Match reference",
        }
    }

    pub(super) fn guidance(self) -> &'static str {
        match self {
            Self::Simplified => concat!(
                "For all requested Head Color views, simplify only the hair geometry: use a continuous scalp base and ",
                "broad connected locks, closing minor through-gaps and merging thin strands. Preserve the overall silhouette, ",
                "parting, length, palette, painted texture and detail, natural resting shape, deliberate asymmetry and ornaments. ",
                "Keep the face, likeness and rendering style. Hair simplification does not itself change expression; preserve the source ",
                "expression unless the user explicitly asked for another. Apply this mode over conflicting reference-plan guidance ",
                "only for hair geometry; keep the rest of the checked Source and plan."
            ),
            Self::ReferenceFaithful => concat!(
                "For all requested Head Color views, match the source hairstyle: keep its silhouette, parting, length, major locks, ",
                "painted texture, palette, deliberate asymmetry and ornaments, preserving its natural resting shape rather than ",
                "incidental wind deformation. Keep the face, expression, likeness and rendering style. Apply this explicit mode ",
                "over conflicting reference-plan guidance only for hair geometry; keep the rest of the checked Source and plan."
            ),
        }
    }
}

impl Route {
    pub(crate) fn head_hair_mode(&self) -> Option<HeadHairMode> {
        self.head_hair_mode
    }
}

impl ViewPromptScope {
    pub(crate) fn save_head_hair_mode(&self, expected: &Route, mode: HeadHairMode) -> R<Route> {
        if self.texture_group.is_some() || expected.completed != 1 {
            return Err(
                "Open the active Color and depth views stage to set Head Color hair.".into(),
            );
        }
        let scope = self.scope()?;
        let live = scope.load()?;
        if &live != expected {
            return Err(
                "The saved views changed. Reopen Color and depth views, then try again.".into(),
            );
        }
        let _locks = scope.lock_for_commit(&live)?;
        // Same existing Character Catalog→Route lease as exact manual view
        // controls, with managed Source proof (including native GIF if any).
        let source = view_pairing::verified_view_sources(&scope, &self.card, &self.source)?;
        if scope.load()? != live {
            return Err(
                "The saved views changed. Reopen Color and depth views, then try again.".into(),
            );
        }
        view_pairing::recheck_view_sources(&scope, &source)?;
        if live.head_hair_mode() == Some(mode) {
            return Ok(live);
        }

        let mut next = live;
        next.head_hair_mode = Some(mode);
        next.save(&scope.folder)?;
        Ok(next)
    }
}
