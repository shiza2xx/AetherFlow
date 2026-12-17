//! Detached playback contract for an already open, verified asset comparison.
//! No IO, project writes, rendering or live capability on its own.
use std::num::NonZeroU32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Play { clip_matches: bool, speed_permille: u16 },
    Pause,
    Seek { ms: u32 },
    Rest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Presented {
    /// None means the authored rest pose; Some(0) is an animated sample.
    pub sample: Option<u32>,
    /// Current render surface sample generation, not a wall clock.
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Decision {
    pub sample: Option<u32>,
    pub playing: bool,
    pub speed_permille: u16,
    pub must_follow: Presented,
    pub duration: NonZeroU32,
}

impl Action {
    pub(crate) fn prepare(self, duration: NonZeroU32, painted: Presented) -> Result<Decision, &'static str> {
        let limit = duration.get();
        if painted.sample.is_some_and(|sample| sample > limit) {
            return Err("The displayed frame is outside the exact clip interval.");
        }
        let (sample, playing, speed_permille) = match self {
            Self::Play { clip_matches: true, speed_permille } if valid_speed(speed_permille) =>
                (Some(painted.sample.filter(|ms| *ms < limit).unwrap_or(0)), true, speed_permille),
            Self::Play { .. } => return Err("Select the exact available shared clip and a supported playback speed."),
            Self::Pause => (painted.sample, false, 1000),
            Self::Seek { ms } if ms <= limit => (Some(ms), false, 1000),
            Self::Seek { .. } => return Err("The requested sample is outside the exact clip interval."),
            Self::Rest => (None, false, 1000),
        };
        Ok(Decision { sample, playing, speed_permille, must_follow: painted, duration })
    }
}

pub(crate) fn valid_speed(speed: u16) -> bool {
    (250..=2000).contains(&speed)
}

impl Decision {
    pub(crate) fn at_elapsed(self, ms: u128) -> Option<u32> {
        if !self.playing { return self.sample; }
        let anchor = u128::from(self.sample?);
        let elapsed = ms.saturating_mul(u128::from(self.speed_permille)) / 1000;
        Some(anchor.saturating_add(elapsed).min(u128::from(self.duration.get())) as u32)
    }

    /// Called only after matching project/window/pair and local control epoch.
    /// Renderer must supply a fresh, actually painted pair, not decoded state.
    pub(crate) fn acknowledges(self, first_generation: u64, shown: Presented, clock_running: bool) -> bool {
        if first_generation <= self.must_follow.generation || shown.generation < first_generation {
            return false;
        }
        if self.playing {
            let Some(start) = self.sample else { return false; };
            let Some(ms) = shown.sample else { return false; };
            // Playback has not been demonstrated by merely painting its
            // anchor. A very short clip may already have painted its end.
            ms > start && ms <= self.duration.get()
                && (clock_running || ms == self.duration.get())
        } else {
            !clock_running && shown.generation == first_generation && shown.sample == self.sample
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn witness(ms: Option<u32>, g: u64) -> Presented { Presented { sample: ms, generation:g } }
    fn duration() -> NonZeroU32 { NonZeroU32::new(4000).unwrap() }

    #[test]
    fn rest_is_not_frame_zero_and_pauses_on_last_painted_sample() {
        let initial = witness(Some(0),17);
        let rest = Action::Rest.prepare(duration(), initial).unwrap();
        assert_eq!(rest.sample,None);
        assert!(!rest.acknowledges(18,witness(Some(0),18),false));
        assert!(!rest.acknowledges(18,witness(None,17),false));
        assert!(rest.acknowledges(18,witness(None,18),false));
        let paused = Action::Pause.prepare(duration(),witness(Some(290),25)).unwrap();
        assert_eq!(paused.sample,Some(290));
        assert!(!paused.acknowledges(26,witness(Some(320),26),false));
        assert!(!paused.acknowledges(26,witness(Some(290),26),true));
        assert!(paused.acknowledges(26,witness(Some(290),26),false));
        let seek = Action::Seek { ms:0 }.prepare(duration(),witness(None,27)).unwrap();
        assert_eq!(seek.sample,Some(0));
        assert!(seek.acknowledges(28,witness(Some(0),28),false));
        assert!(Action::Seek { ms:4001 }.prepare(duration(),initial).is_err());
    }

    #[test]
    fn play_requires_a_new_moving_frame_and_speed_is_exact_and_bounded() {
        let initial = witness(Some(500),30);
        let play = Action::Play { clip_matches:true, speed_permille:1500 }.prepare(duration(), initial).unwrap();
        assert_eq!(play.at_elapsed(0),Some(500));
        assert_eq!(play.at_elapsed(800),Some(1700));
        assert_eq!(play.at_elapsed(u128::MAX),Some(4000));
        assert!(!play.acknowledges(31,witness(Some(500),31),true));
        assert!(!play.acknowledges(31,witness(Some(650),30),true));
        assert!(play.acknowledges(31,witness(Some(650),32),true));
        assert!(play.acknowledges(31,witness(Some(4000),40),false));
        assert!(!play.acknowledges(31,witness(Some(1300),32),false));
        assert!(Action::Play { clip_matches:false, speed_permille:1500 }.prepare(duration(),initial).is_err());
        assert!(Action::Play { clip_matches:true, speed_permille:2001 }.prepare(duration(),initial).is_err());
        assert_eq!(Action::Play { clip_matches:true, speed_permille:1000 }
            .prepare(duration(),witness(Some(4000),48)).unwrap().sample,Some(0));
    }
}
