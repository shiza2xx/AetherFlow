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
pub(crate) struct OpenScreen {
    pub(super) id: Uuid,
    pub(super) from: NavWitness,
    pub(super) target: Screen,
}

impl OpenScreen {
    pub(super) fn confirm_input(&self, enabled: bool, current: Option<&NavWitness>, can_leave: bool)
        -> Result<(), &'static str> {
        if !enabled { return Err("This window has not opted into navigation."); }
        if !can_leave { return Err("Finish or close the current edit before navigating."); }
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
    let command=OpenScreen { id:Uuid::new_v4(), from:source.clone(), target:Screen::Characters };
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
