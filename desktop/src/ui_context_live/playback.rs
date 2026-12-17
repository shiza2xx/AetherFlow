//! Local control of one already presented managed Current/Candidate pair.
use crate::asset_version_compare::control::{self, Decision, Presented};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::num::NonZeroU32;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(crate) struct Target {
    pub project_id: String,
    pub window_instance: Uuid,
    pub asset_id: String,
    pub current_sha256: String,
    pub candidate_sha256: String,
    pub clip: String,
    pub duration_ms: u32,
    pub proof: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag="kind", rename_all="kebab-case", deny_unknown_fields)]
pub(crate) enum Action {
    Play { animation: String, #[serde(rename="speedPermille")] speed_permille: u16 },
    Pause,
    Seek { #[serde(rename="timeMs")] time_ms: u32 },
    Rest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
pub(crate) struct Command {
    pub id: Uuid,
    pub target: Target,
    pub action: Action,
}

impl Command {
    pub(super) fn valid(&self) -> bool {
        let digest = |value: &str| value.len() == 64
            && value.bytes().all(|b| b.is_ascii_digit() || matches!(b,b'a'..=b'f'));
        !self.id.is_nil() && !self.target.proof.is_nil() && !self.target.window_instance.is_nil()
            && !self.target.project_id.is_empty() && self.target.project_id.len() <= 96
            && !self.target.asset_id.is_empty() && self.target.asset_id.len() <= 96
            && !self.target.clip.is_empty() && self.target.clip.len() <= 120
            && !self.target.clip.chars().any(char::is_control)
            && digest(&self.target.current_sha256) && digest(&self.target.candidate_sha256)
            && self.target.current_sha256 != self.target.candidate_sha256
            && self.target.duration_ms > 0
            && match &self.action {
                Action::Play { animation, speed_permille } =>
                    animation == &self.target.clip && control::valid_speed(*speed_permille),
                Action::Seek { time_ms } => *time_ms <= self.target.duration_ms,
                Action::Pause | Action::Rest => true,
            }
    }

    pub(super) fn prepare(&self, paint: Presented) -> Option<Decision> {
        if !self.valid() { return None; }
        let action=match &self.action {
            Action::Play { speed_permille, .. } => control::Action::Play {
                clip_matches:true,speed_permille:*speed_permille
            },
            Action::Pause => control::Action::Pause,
            Action::Seek { time_ms } => control::Action::Seek { ms:*time_ms },
            Action::Rest => control::Action::Rest,
        };
        action.prepare(NonZeroU32::new(self.target.duration_ms)?,paint).ok()
    }

    pub(super) fn receipt(&self, paint: Presented, playing: bool) -> Value {
        json!({"projectId":self.target.project_id,"commandId":self.id,
            "assetId":self.target.asset_id,"currentSha256":self.target.current_sha256,
            "candidateSha256":self.target.candidate_sha256,"clip":self.target.clip,
            "sampleMs":paint.sample,"pose":if paint.sample.is_none() {"authored-rest"} else {"animation"},
            "status":"presented","playing":playing})
    }

    pub(super) fn matches_receipt(&self, reply: &Value) -> bool {
        let nullable=reply.get("sampleMs")
            .is_some_and(|ms| ms.is_null() || ms.as_u64().is_some_and(|v| v<=u64::from(self.target.duration_ms)));
        let expected = match &self.action {
            Action::Play { .. } => reply["sampleMs"].as_u64().is_some_and(|v| v>0)
                && (reply["playing"]==true || reply["sampleMs"]==self.target.duration_ms),
            Action::Pause => reply["playing"]==false,
            Action::Seek { time_ms } => reply["sampleMs"]==*time_ms && reply["playing"]==false,
            Action::Rest => reply["sampleMs"].is_null() && reply["playing"]==false,
        };
        nullable && expected && reply["projectId"]==self.target.project_id && reply["commandId"]==json!(self.id)
            && reply["assetId"]==self.target.asset_id && reply["status"]=="presented"
            && reply["currentSha256"]==self.target.current_sha256 && reply["candidateSha256"]==self.target.candidate_sha256
            && reply["clip"]==self.target.clip && reply["playing"].is_boolean()
            && reply["pose"]==if reply["sampleMs"].is_null() {"authored-rest"} else {"animation"}
    }
}

use super::transport::{self, Capability, NativeQuery};
use crate::{Studio, asset_version_compare::PlaybackScope};
use gpui::{Context, EntityId, Window};
use std::{cell::RefCell, path::Path, rc::Rc, time::Instant};

#[derive(Clone)]
pub(super) struct Proof {
    target: Target,
    surface: EntityId,
    control_epoch: u64,
}

pub(super) struct Waiting {
    pub query: NativeQuery,
    command: Command,
    decision: Decision,
    surface: EntityId,
    control_epoch: u64,
    first_generation: u64,
}

impl Target {
    fn matches(&self, window: Uuid, scope: &PlaybackScope) -> bool {
        self.window_instance==window && self.project_id==scope.project
            && self.asset_id==scope.asset && self.current_sha256==scope.current
            && self.candidate_sha256==scope.candidate && self.clip==scope.clip
            && self.duration_ms==scope.duration_ms
    }
}

pub(super) fn paint_context(
    context: &mut Value, proof: &Rc<RefCell<Option<Proof>>>, scope: Option<PlaybackScope>,
    project: &str, instance: Uuid, window:&Window, cx:&gpui::App,
) {
    let Some(scope)=scope.filter(|scope| scope.project==project) else {
        proof.borrow_mut().take();
        return;
    };
    let Some((sample, _))=scope.surface.read(cx).comparison_live_paint(window) else {
        proof.borrow_mut().take();
        return;
    };
    // Issue on successful native raster paint, not when registering a clip.
    let target=Target {
        project_id:scope.project,window_instance:instance,asset_id:scope.asset,
        current_sha256:scope.current,candidate_sha256:scope.candidate,clip:scope.clip,
        duration_ms:scope.duration_ms,proof:Uuid::new_v4(),
    };
    context["comparisonPlayback"]=json!({
        "target":target,"sampleMs":sample,"playing":scope.playing
    });
    *proof.borrow_mut()=Some(Proof {target,surface:scope.surface.entity_id(),control_epoch:scope.control_epoch});
}

impl Studio {
    pub(crate) fn service_live_playback(&mut self, window:&Window, cx:&mut Context<Self>) {
        let Some(state)=self.live_ui_context.0.as_ref() else { return; };
        if !state.playback_enabled || (state.playback_wait.is_none()
            && !state.pending.as_ref().is_some_and(|query| query.playback.is_some())) {
            return;
        }
        let scope=self.exact_playback_scope();
        let state=self.live_ui_context.0.as_mut().unwrap();
        if let Some(waiting)=state.playback_wait.take() {
            if Instant::now() >= waiting.query.expires { return; }
            let Some(scope)=scope else { return; };
            if waiting.surface!=scope.surface.entity_id() || waiting.control_epoch!=scope.control_epoch
                || !waiting.command.target.matches(state.instance,&scope)
            {
                return;
            }
            if let Some((sample,generation))=scope.surface.read(cx).comparison_live_paint(window) {
                let shown=Presented {sample,generation};
                if waiting.decision.acknowledges(waiting.first_generation,shown,scope.playing) {
                    waiting.query.reply(Some(waiting.command.receipt(shown,scope.playing)));
                    return;
                }
            }
            state.playback_wait=Some(waiting);
            window.request_animation_frame();
            return;
        }
        let Some(mut query)=state.pending.take() else { return; };
        let Some(command)=query.playback.take() else { return; };
        let Some(scope)=scope else { return; };
        let Some(proof)=state.playback_proof.borrow_mut().take() else { return; };
        if Instant::now() >= query.expires || !command.target.matches(state.instance,&scope)
            || command.target!=proof.target || proof.control_epoch!=scope.control_epoch
            || proof.surface!=scope.surface.entity_id()
        {
            return;
        }
        let Some((sample,generation))=scope.surface.read(cx).comparison_live_paint(window) else { return; };
        let Some(decision)=command.prepare(Presented {sample,generation}) else { return; };
        let Some((control_epoch,first_generation))=self.apply_exact_playback(decision,&scope,cx) else { return; };
        let state=self.live_ui_context.0.as_mut().unwrap();
        state.playback_wait=Some(Waiting {query,command,decision,control_epoch,first_generation,
            surface:scope.surface.entity_id()});
        window.request_animation_frame();
    }
}

pub(crate) fn request(cap: Option<Capability>, root:&Path, project:&str, command:Command) -> Result<Value,String> {
    if command.target.project_id!=project || !command.valid() {
        return Err("Pass a current comparison playback target and an exact supported command.".into());
    }
    let reply=cap.ok_or(transport::NOT_LIVE)
        .and_then(|cap| cap.playback(project,transport::scope_tag(root,project),command.clone()))
        .map_err(str::to_owned)?;
    if command.matches_receipt(&reply) { Ok(reply) } else { Err(transport::NOT_LIVE.into()) }
}
