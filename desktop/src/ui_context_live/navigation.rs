//! Draft partial parity: existing top-level screens only, never raw selectors or user text.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all="kebab-case")]
pub(super) enum Screen { Dashboard, Projects, Characters, Assets, Gallery, Notebook, Planner, UnityActivity, Settings }

impl Screen {
    pub(super) fn from_page(page: crate::Page) -> Option<Self> {
        use crate::Page;
        Some(match page {
            Page::Dashboard=>Self::Dashboard, Page::Projects=>Self::Projects,
            Page::Characters=>Self::Characters, Page::Assets=>Self::Assets,
            Page::References=>Self::Gallery, Page::Notebook=>Self::Notebook,
            Page::Tasks=>Self::Planner, Page::Unity=>Self::UnityActivity,
            Page::Settings=>Self::Settings,
            _=>return None,
        })
    }

    pub(super) fn page(self) -> crate::Page {
        use crate::Page;
        match self {
            Self::Dashboard=>Page::Dashboard, Self::Projects=>Page::Projects,
            Self::Characters=>Page::Characters, Self::Assets=>Page::Assets,
            Self::Gallery=>Page::References, Self::Notebook=>Page::Notebook,
            Self::Planner=>Page::Tasks, Self::UnityActivity=>Page::Unity,
            Self::Settings=>Page::Settings,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(super) struct NavWitness {
    pub(super) project_id: String,
    pub(super) window_instance: Uuid,
    pub(super) screen: Screen,
    pub(super) screen_proof: Uuid,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(super) struct ProductionTarget {
    pub(super) character_id: String,
    pub(super) expected_revision: u64,
    pub(super) step_key: String,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(super) struct ProductionReceipt {
    pub(super) character_id: String,
    pub(super) route_revision: u64,
    pub(super) visible_step_key: String,
    pub(super) loaded_saved_step_key: Option<String>,
}

impl ProductionTarget {
    pub(super) fn confirm_receipt(&self, value: &ProductionReceipt) -> Result<(), &'static str> {
        if self.character_id != value.character_id || self.expected_revision != value.route_revision
            || self.step_key != value.visible_step_key {
            return Err("The exact Character production step was not painted.");
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(super) struct AssetTarget {
    pub(super) asset_job_id: String,
    pub(super) expected_workflow_revision: u64,
    pub(super) saved_stage: crate::asset_studio_jobs::Stage,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(super) struct AssetReceipt {
    pub(super) asset_job_id: String,
    pub(super) workflow_revision: u64,
    pub(super) saved_stage: crate::asset_studio_jobs::Stage,
}

impl AssetTarget {
    pub(super) fn confirm_receipt(&self, value: &AssetReceipt) -> Result<(), &'static str> {
        if self.asset_job_id != value.asset_job_id
            || self.expected_workflow_revision != value.workflow_revision
            || self.saved_stage != value.saved_stage {
            return Err("The exact saved Asset Studio job and stage were not painted.");
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(crate) struct OpenScreen {
    pub(super) id: Uuid,
    pub(super) from: NavWitness,
    pub(super) target: Screen,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub(super) production: Option<ProductionTarget>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub(super) asset: Option<AssetTarget>,
}

impl OpenScreen {
    pub(super) fn confirm_input(&self, enabled: bool, current: Option<&NavWitness>, can_leave: bool)
        -> Result<(), &'static str> {
        if !enabled { return Err("This window has not opted into navigation."); }
        if !can_leave { return Err("Finish or close the current edit before navigating."); }
        if self.production.is_some() && (self.target != Screen::Characters || self.from.screen != Screen::Characters) {
            return Err("Open the exact active Character in Characters first.");
        }
        if self.asset.is_some() && (self.production.is_some() || self.target != Screen::Assets || self.from.screen != Screen::Assets) {
            return Err("Open the plain Assets screen before requesting a saved job.");
        }
        if self.id.is_nil() || current != Some(&self.from) {
            return Err("Live screen changed. Read the current context first.");
        }
        Ok(())
    }

    pub(super) fn confirm_presentation(&self, observed: &NavWitness) -> Result<(), &'static str> {
        if observed.project_id != self.from.project_id
            || observed.window_instance != self.from.window_instance
            || observed.screen != self.target
            || (self.from.screen != self.target && observed.screen_proof == self.from.screen_proof)
        {
            return Err("The requested screen was not confirmed in this window.");
        }
        Ok(())
    }
}

#[test]
fn same_name_or_a_saved_screen_does_not_authorize_navigation() {
    let source=NavWitness { project_id:"project-own".into(), window_instance:Uuid::new_v4(),
        screen:Screen::Notebook, screen_proof:Uuid::new_v4() };
    let command=OpenScreen { id:Uuid::new_v4(), from:source.clone(), target:Screen::Characters, production:None, asset:None };
    assert!(command.confirm_input(false,Some(&source),true).is_err());
    assert!(command.confirm_input(true,Some(&source),false).is_err());
    assert!(command.confirm_input(true,None,true).is_err());
    assert!(command.confirm_input(true,Some(&source),true).is_ok());
    let mut stale=source.clone();
    stale.screen=Screen::Characters;
    assert!(command.confirm_presentation(&stale).is_err());
    stale.screen_proof=Uuid::new_v4();
    assert!(command.confirm_presentation(&stale).is_ok());
    stale.window_instance=Uuid::new_v4();
    assert!(command.confirm_presentation(&stale).is_err());
}

#[test]
fn production_navigation_cannot_claim_earlier_step_rewound_the_saved_route() {
    let source=NavWitness { project_id:"project-own".into(), window_instance:Uuid::new_v4(),
        screen:Screen::Characters, screen_proof:Uuid::new_v4() };
    let production=ProductionTarget {character_id:"character-exact".into(), expected_revision:3, step_key:"source".into()};
    let command=OpenScreen { id:Uuid::new_v4(), from:source.clone(), target:Screen::Characters, production:Some(production.clone()), asset:None };
    let mut origin=source.clone();
    origin.screen=Screen::Notebook;
    let wrong=OpenScreen { id:Uuid::new_v4(), from:origin.clone(), target:Screen::Characters, production:Some(production.clone()), asset:None };
    assert!(wrong.confirm_input(true,Some(&origin),true).is_err());
    assert!(command.confirm_input(true,Some(&source),true).is_ok());
    let mut receipt=ProductionReceipt {character_id:production.character_id.clone(), route_revision:3,
        visible_step_key:"source".into(), loaded_saved_step_key:Some("views".into())};
    assert!(production.confirm_receipt(&receipt).is_ok());
    receipt.route_revision=4;
    assert!(production.confirm_receipt(&receipt).is_err());
    receipt.route_revision=3;
    receipt.visible_step_key="views".into();
    assert!(production.confirm_receipt(&receipt).is_err());
}

#[test]
fn same_name_or_a_stale_saved_asset_revision_never_substitutes_another_job() {
    use crate::asset_studio_jobs::Stage;
    let origin=NavWitness {project_id:"project-own".into(), window_instance:Uuid::new_v4(),
        screen:Screen::Assets, screen_proof:Uuid::new_v4()};
    let exact=AssetTarget {asset_job_id:"job-a".into(),expected_workflow_revision:42,saved_stage:Stage::Images};
    let cmd=OpenScreen {id:Uuid::new_v4(),from:origin.clone(),target:Screen::Assets,
        production:None,asset:Some(exact.clone())};
    assert!(cmd.confirm_input(true,Some(&origin),true).is_ok());
    let mut both=cmd.clone();
    both.production=Some(ProductionTarget {character_id:"character-exact".into(),expected_revision:5,step_key:"source".into()});
    assert!(both.confirm_input(true,Some(&origin),true).is_err());
    let mut shown=AssetReceipt {asset_job_id:"job-a".into(),workflow_revision:42,saved_stage:Stage::Images};
    assert!(exact.confirm_receipt(&shown).is_ok());
    shown.asset_job_id="job-b".into();
    assert!(exact.confirm_receipt(&shown).is_err());
    shown.asset_job_id="job-a".into();
    shown.workflow_revision=43;
    assert!(exact.confirm_receipt(&shown).is_err());
    shown.workflow_revision=42;
    shown.saved_stage=Stage::Geometry;
    assert!(exact.confirm_receipt(&shown).is_err());
    for stage in [Stage::Geometry, Stage::Assembly] {
        shown.saved_stage=stage;
        let late = AssetTarget {saved_stage:stage,..exact.clone()};
        assert!(late.confirm_receipt(&shown).is_ok());
        shown.workflow_revision=41;
        assert!(late.confirm_receipt(&shown).is_err());
        shown.workflow_revision=42;
    }
}
