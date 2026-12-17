//! Shared playback is a narrower use of the existing Workbench GLB decoder.
//! One exact comparison frame contains both poses or neither.
use super::{Active, Studio, control};
use crate::{button, glb, glb_animation, small};
use gpui::{Context, Div, ParentElement, Styled, div};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) struct SharedMotion {
    current: glb_animation::Clip,
    candidate: glb_animation::Clip,
    pub(super) duration_ms: u32,
}

impl SharedMotion {
    pub(super) fn read(
        current: Arc<glb::Scene>,
        current_sha: &str,
        candidate: Arc<glb::Scene>,
        candidate_sha: &str,
    ) -> Result<Arc<Self>, String> {
        glb_animation::comparison_geometry_budget(&current, &candidate)?;
        let current = glb_animation::decode_comparison(current, current_sha)
            .map_err(|error| format!("Current: {error}"))?;
        let candidate = glb_animation::decode_comparison(candidate, candidate_sha)
            .map_err(|error| format!("Candidate: {error}"))?;
        let duration_ms = current.shared_duration(&candidate)?;
        Ok(Arc::new(Self {
            current,
            candidate,
            duration_ms,
        }))
    }

    pub(crate) fn duration_ms(&self) -> u32 {
        self.duration_ms
    }

    pub(crate) fn poses(&self, time_ms: u32) -> Result<(glb::Scene, glb::Scene), String> {
        if time_ms > self.duration_ms {
            return Err("That sample is outside the shared clip interval.".into());
        }
        // Convert once using f64 division before rounding to f32. The shared
        // whole-ms endpoint cannot round beyond either exact key range.
        let time = (f64::from(time_ms) / 1000.) as f32;
        let current = self
            .current
            .comparison_pose(time)
            .map_err(|e| format!("Current: {e}"))?;
        let candidate = self
            .candidate
            .comparison_pose(time)
            .map_err(|e| format!("Candidate: {e}"))?;
        Ok((current, candidate))
    }

    pub(super) fn name(&self) -> &str {
        &self.current.name
    }
}

#[derive(Clone, Copy)]
enum Command {
    PlayPause,
    Seek(i32),
    Rest,
}

impl Studio {
    fn change_comparison_motion(&mut self, how: Command, cx: &mut Context<Self>) {
        let Some(active) = self.asset_comparison.active.as_ref() else {
            return;
        };
        let Ok(motion) = &active.motion else { return };
        if self.comparison_origin().as_ref() != Some(active.origin.as_ref())
            || active.proof.recheck().is_err()
        {
            let proof = active.proof.clone();
            self.asset_comparison.retire_changed(&proof);
            self.adjust(cx);
            return;
        }
        let duration = motion.duration_ms;
        let Some(active) = self.asset_comparison.active.as_mut() else {
            return;
        };
        let was_playing = active.clock.take().is_some();
        active.control_epoch = active.control_epoch.wrapping_add(1);
        let surface = &active.surface;
        let visible_time = surface.read(cx).comparison_painted_time();
        let base = if was_playing || surface.read(cx).motion_error() {
            visible_time
        } else {
            surface.read(cx).comparison_position()
        };
        match how {
            Command::Rest => surface.update(cx, |s, cx| s.set_comparison_sample(None, false, cx)),
            Command::Seek(d) => {
                let time = (i64::from(base.unwrap_or(0)) + i64::from(d))
                    .clamp(0, i64::from(duration)) as u32;
                surface.update(cx, |s, cx| s.set_comparison_sample(Some(time), false, cx));
            }
            Command::PlayPause if was_playing => {
                // Pause on what actually painted, not a slow in-flight pose.
                surface.update(cx, |s, cx| s.set_comparison_sample(visible_time, false, cx));
            }
            Command::PlayPause => {
                let anchor = visible_time.filter(|ms| *ms < duration).unwrap_or(0);
                self.start_exact_comparison_clock(anchor,duration,1000,cx);
            }
        }
        cx.notify();
    }

    fn start_exact_comparison_clock(&mut self, anchor: u32, duration: u32, speed: u16,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.asset_comparison.active.as_mut() else { return; };
        let surface = &active.surface;
        let token = Arc::new(());
        active.clock = Some(token.clone());
        surface.update(cx, |s, cx| s.set_comparison_sample(Some(anchor), true, cx));
        let start = Instant::now();
        let timer = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                timer.timer(Duration::from_millis(50)).await;
                let continuation = this.update(cx, |s, cx| {
                    let Some(active) = s.asset_comparison.active.as_mut() else {
                        return false;
                    };
                    if !active
                        .clock
                        .as_ref()
                        .is_some_and(|clock| Arc::ptr_eq(clock, &token))
                    {
                        return false;
                    }
                    if active.surface.read(cx).motion_error() {
                        active.clock = None;
                        cx.notify();
                        return false;
                    }
                    // Never enqueue a second pose while the previous
                    // pair is computing or waiting for actual paint.
                    if !active.surface.read(cx).comparison_clock_ready() {
                        return true;
                    }
                    let elapsed = start.elapsed().as_millis().saturating_mul(u128::from(speed)) / 1000;
                    let time = u128::from(anchor).saturating_add(elapsed)
                        .min(u128::from(duration))
                        as u32;
                    let playing = time < duration;
                    active.surface.update(cx, |surface, cx| {
                        surface.set_comparison_sample(Some(time), playing, cx);
                    });
                    if !playing {
                        active.clock = None;
                        cx.notify();
                    }
                    playing
                });
                if !matches!(continuation, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn apply_verified_motion(&mut self, decision: control::Decision,
        cx: &mut Context<Self>,
    ) -> Option<(u64,u64)> {
        let active = self.asset_comparison.active.as_mut()?;
        let motion = active.motion.as_ref().ok()?;
        if decision.duration.get() != motion.duration_ms || !active.shown { return None; }
        let surface=active.surface.clone();
        active.clock = None;
        active.control_epoch = active.control_epoch.checked_add(1)?;
        let epoch=active.control_epoch;
        if decision.playing {
            self.start_exact_comparison_clock(decision.sample?, decision.duration.get(), decision.speed_permille,cx);
        } else {
            surface.update(cx, |s,cx| s.set_comparison_sample(decision.sample,false,cx));
        }
        cx.notify();
        let generation=surface.read(cx).comparison_generation()?;
        Some((epoch,generation))
    }

    pub(super) fn comparison_motion_controls(
        &self,
        active: &Active,
        cx: &mut Context<Self>,
    ) -> Div {
        let row = div().flex().flex_col().gap_1();
        let motion = match &active.motion {
            Ok(motion) => motion,
            Err(reason) => return row.child(small(format!("Rest only. {reason}"))),
        };
        let clock = active.clock.is_some();
        row.child(small(format!(
            "Shared clip: {} · {:.3} s",
            motion.name(),
            f64::from(motion.duration_ms) / 1000.
        )))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .child(button(
                    "review-compare-motion-play",
                    if clock { "Pause" } else { "Play both" },
                    clock,
                    cx,
                    |s, cx| s.change_comparison_motion(Command::PlayPause, cx),
                ))
                .child(button(
                    "review-compare-motion-rest",
                    "Rest pose",
                    false,
                    cx,
                    |s, cx| s.change_comparison_motion(Command::Rest, cx),
                ))
                .child(button(
                    "review-compare-motion-back",
                    "−0.25 s",
                    false,
                    cx,
                    |s, cx| s.change_comparison_motion(Command::Seek(-250), cx),
                ))
                .child(button(
                    "review-compare-motion-forward",
                    "+0.25 s",
                    false,
                    cx,
                    |s, cx| s.change_comparison_motion(Command::Seek(250), cx),
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    fn tiny_skin(
        name: Option<&str>,
        start: f32,
        end: f32,
        offset: f32,
        distance: f32,
    ) -> Arc<glb::Scene> {
        // Self-contained, one genuine triangular mesh skinned to one joint,
        // and a named (or deliberately unnamed) linear translation channel.
        let mut bin = Vec::new();
        for p in [0_f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
            bin.extend(p.to_le_bytes());
        }
        for _ in 0..3 {
            for n in [0_f32, 0., 1.] {
                bin.extend(n.to_le_bytes());
            }
        }
        bin.extend([0u8; 24]); // three VEC4 U16 joint index sets
        for _ in 0..3 {
            for w in [1_f32, 0., 0., 0.] {
                bin.extend(w.to_le_bytes());
            }
        }
        for p in [start, end, offset, 0., 0., offset + distance, 0., 0.] {
            bin.extend(p.to_le_bytes());
        }
        let mut d = json!({
            "asset":{"version":"2.0"},
            "scenes":[{"nodes":[0,1]}],"scene":0,
            "nodes":[{"mesh":0,"skin":0},{"name":"Root"}],
            "skins":[{"joints":[1]}],
            "buffers":[{"byteLength":bin.len()}],
            "bufferViews":[
                {"buffer":0,"byteLength":36},
                {"buffer":0,"byteOffset":36,"byteLength":36},
                {"buffer":0,"byteOffset":72,"byteLength":24},
                {"buffer":0,"byteOffset":96,"byteLength":48},
                {"buffer":0,"byteOffset":144,"byteLength":8},
                {"buffer":0,"byteOffset":152,"byteLength":24}
            ],
            "accessors":[
                {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                {"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"},
                {"bufferView":2,"componentType":5123,"count":3,"type":"VEC4"},
                {"bufferView":3,"componentType":5126,"count":3,"type":"VEC4"},
                {"bufferView":4,"componentType":5126,"count":2,"type":"SCALAR","min":[start],"max":[end]},
                {"bufferView":5,"componentType":5126,"count":2,"type":"VEC3"}
            ],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1,"JOINTS_0":2,"WEIGHTS_0":3}}]}],
            "animations":[{
                "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}],
                "samplers":[{"input":4,"output":5}]
            }]
        });
        if let Some(name) = name {
            d["animations"][0]["name"] = Value::String(name.to_owned());
        }
        let mut metadata = serde_json::to_vec(&d).unwrap();
        while metadata.len() % 4 != 0 {
            metadata.push(b' ');
        }
        let mut bytes = b"glTF".to_vec();
        for item in [
            2,
            (28 + metadata.len() + bin.len()) as u32,
            metadata.len() as u32,
            0x4e4f534a,
        ] {
            bytes.extend(item.to_le_bytes());
        }
        bytes.extend(metadata);
        bytes.extend((bin.len() as u32).to_le_bytes());
        bytes.extend(0x004e4942u32.to_le_bytes());
        bytes.extend(bin);
        Arc::new(glb::parse_staged_bytes("rig.glb".into(), bytes).unwrap())
    }

    fn compare(a: &Arc<glb::Scene>, b: &Arc<glb::Scene>) -> Result<Arc<SharedMotion>, String> {
        SharedMotion::read(
            a.clone(),
            &format!("{:x}", Sha256::digest(&*a.bytes)),
            b.clone(),
            &format!("{:x}", Sha256::digest(&*b.bytes)),
        )
    }

    #[test]
    fn both_exact_skins_sample_one_whole_millisecond_interval_without_replacing_rest() {
        let end = 2.50025_f32;
        let a = tiny_skin(Some("Walk · снег"), 0., end, 0.2, 0.75);
        let b = tiny_skin(Some("Walk · снег"), 0., end, -0.4, -0.55);
        let shared = compare(&a, &b).unwrap();
        assert_eq!(shared.duration_ms(), 2500);
        assert_eq!(shared.current.length_ms, 2501);
        assert_eq!(shared.candidate.length_ms, 2501);
        assert_eq!(shared.name(), "Walk · снег");
        let (current, candidate) = shared.poses(500).unwrap();
        let x = |s: &glb::Scene| s.parts[0].verts[0].pos.x;
        assert!((x(&current) - (0.2 + 0.75 * 0.5 / end)).abs() < 1e-6);
        assert!((x(&candidate) - (-0.4 - 0.55 * 0.5 / end)).abs() < 1e-6);
        assert!(Arc::ptr_eq(&current.bytes, &a.bytes) && Arc::ptr_eq(&candidate.bytes, &b.bytes));
        assert_eq!(x(&a), 0.);
        assert_eq!(x(&b), 0.);
        let (a0, b0) = shared.poses(0).unwrap();
        assert_eq!(x(&a0), 0.2);
        assert_eq!(x(&b0), -0.4);
        assert!(shared.poses(2500).is_ok());
        assert!(shared.poses(2501).is_err());
        assert!(SharedMotion::read(a.clone(), &"0".repeat(64), b, &"0".repeat(64)).is_err());
    }

    #[test]
    fn matching_never_uses_display_cleanup_or_a_rounded_equal_endpoint() {
        let end = 2.50025_f32;
        let a = tiny_skin(Some("Walk"), 0., end, 0.2, 0.75);
        for (name, start, stop, reason) in [
            (Some("walk"), 0., end, "do not match exactly"),
            (Some("Walk "), 0., end, "do not match exactly"),
            (Some("Walk\n"), 0., end, "explicit clip name"),
            (None, 0., end, "explicit clip name"),
            (Some("   "), 0., end, "explicit clip name"),
            (Some("Walk"), 0.375, end, "start at 0 seconds"),
            (Some("Walk"), 0., 2.5005, "end times do not match exactly"),
        ] {
            let b = tiny_skin(name, start, stop, -0.2, 0.5);
            assert_eq!((stop * 1000.).ceil(), (end * 1000.).ceil());
            assert_eq!((stop * 1000.).floor(), (end * 1000.).floor());
            assert!(compare(&a, &b).err().unwrap().contains(reason), "{name:?}");
        }
        let unnamed = tiny_skin(None, 0., end, 0., 0.5);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("legacy.glb");
        std::fs::write(&path, &*unnamed.bytes).unwrap();
        assert_eq!(glb_animation::load(&path).unwrap().name, "Animation");
    }
}
