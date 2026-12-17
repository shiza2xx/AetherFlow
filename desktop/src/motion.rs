//! Short visual transitions that never delay navigation or model work.
use crate::{Page, Tab};
use gpui::{Animation, AnimationExt, AnyElement, Div, IntoElement, div, prelude::*, px, rgb};
use std::{cell::Cell, rc::Rc, time::Duration};

#[derive(Default)]
pub struct Motion {
    shown: Option<(Page, Tab)>,
    pub page: usize,
    pub dock: usize,
}

impl Motion {
    pub fn observe(&mut self, page: Page, dock: Tab, enabled: bool) {
        let previous = self.shown.replace((page, dock));
        if !enabled {
            self.page = 0;
            self.dock = 0;
            return;
        }
        let Some((old_page, old_dock)) = previous else {
            return;
        };
        if page != old_page {
            self.page = self.page.wrapping_add(1).max(1);
            // The page transition already covers the dock on initial entry.
            self.dock = 0;
        } else if page == Page::Review && dock != old_dock {
            self.dock = self.dock.wrapping_add(1).max(1);
        }
    }
}

pub fn enter(
    el: Div,
    id: &'static str,
    generation: usize,
    enabled: bool,
    milliseconds: u64,
    lift: f32,
) -> AnyElement {
    enter_tracked(el, id, generation, enabled, milliseconds, lift, None)
}

// A capture's sprite is the actual bitmap, not the transitional shell
// compositing it below full opacity. Report the real layout progress instead
// of estimating when the animation ends.
pub(crate) fn enter_tracked(
    el: Div,
    id: &'static str,
    generation: usize,
    enabled: bool,
    milliseconds: u64,
    lift: f32,
    settled: Option<Rc<Cell<bool>>>,
) -> AnyElement {
    if !enabled || generation == 0 {
        if let Some(settled) = &settled {
            settled.set(true);
        }
        return el.into_any_element();
    }
    el.with_animation(
        (id, generation),
        Animation::new(Duration::from_millis(milliseconds)).with_easing(ease_out),
        move |el, progress| {
            if let Some(settled) = &settled {
                settled.set(progress == 1.0);
            }
            el.opacity(0.60 + 0.40 * progress)
                .relative()
                .top(px(lift * (1.0 - progress)))
        },
    )
    .into_any_element()
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

pub fn busy_bar(id: &'static str, enabled: bool) -> AnyElement {
    let banner = div()
        .text_size(px(11.))
        .flex_shrink_0()
        .text_color(rgb(0x9e9e9e));
    if !enabled {
        return banner.child("░▒▓").into_any_element();
    }
    banner
        .with_animation(
            id,
            Animation::new(Duration::from_millis(940)).repeat(),
            |el, t| el.child(busy_text(t)),
        )
        .into_any_element()
}

fn busy_text(t: f32) -> String {
    const INK: [char; 4] = ['░', '▒', '▓', '█'];
    (0..10)
        .map(|column| {
            let wave = ((column as f32 / 10.0 - t) * std::f32::consts::TAU).cos();
            let level = ((0.5 + 0.5 * wave) * 3.0).round() as usize;
            INK[level]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_destination_starts_a_transition() {
        let mut motion = Motion::default();
        for _ in 0..3 {
            motion.observe(Page::Dashboard, Tab::Review, true);
            assert_eq!(motion.page, 0);
        }
        motion.observe(Page::Review, Tab::Review, true);
        assert_eq!((motion.page, motion.dock), (1, 0));
        motion.observe(Page::Review, Tab::Tools, true);
        assert_eq!((motion.page, motion.dock), (1, 1));
        motion.observe(Page::Review, Tab::Tools, true);
        assert_eq!((motion.page, motion.dock), (1, 1));
        motion.observe(Page::Review, Tab::Review, true);
        assert_eq!((motion.page, motion.dock), (1, 2));
        motion.observe(Page::Assets, Tab::Review, true);
        assert_eq!((motion.page, motion.dock), (2, 0));
    }

    #[test]
    fn reduced_motion_does_not_replay_a_finished_transition() {
        let mut motion = Motion::default();
        motion.observe(Page::Dashboard, Tab::Review, true);
        motion.observe(Page::Assets, Tab::Review, true);
        motion.observe(Page::Settings, Tab::Review, false);
        motion.observe(Page::Review, Tab::Codex, false);
        motion.observe(Page::Review, Tab::Codex, true);
        assert_eq!((motion.page, motion.dock), (0, 0));
    }

    #[test]
    fn progress_wave_is_loopable_glyph_only_and_easing_monotone() {
        assert_eq!(busy_text(0.0), busy_text(1.0));
        assert_ne!(busy_text(0.0), busy_text(0.25));
        assert!(
            busy_text(0.4)
                .chars()
                .all(|c| matches!(c, '░' | '▒' | '▓' | '█'))
        );
        let samples: Vec<_> = (0..=10).map(|i| ease_out(i as f32 / 10.0)).collect();
        assert_eq!(samples[0], 0.0);
        assert_eq!(samples[10], 1.0);
        assert!(samples.windows(2).all(|s| s[0] < s[1]));
    }
}
