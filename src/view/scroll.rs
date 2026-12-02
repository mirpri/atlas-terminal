//! Smooth kinetic scrolling and viewport line paging.

use std::rc::Rc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions, Scroll};
use gpui::Context;

use super::AtlasView;

const SCROLL_GESTURE_GAP: Duration = Duration::from_millis(100);

pub(super) struct ScrollMotion {
    position: f64,
    target: f64,
    last_input: Instant,
}

impl ScrollMotion {
    fn new(offset: usize, now: Instant) -> Self {
        Self {
            position: offset as f64,
            target: offset as f64,
            last_input: now,
        }
    }

    fn sync_grid(&mut self, offset: usize, history: usize) {
        // The terminal advances display_offset as new output arrives in scrollback.
        let shift = offset as f64 - self.position.ceil();
        self.position = (self.position + shift).clamp(0.0, history as f64);
        self.target = (self.target + shift).clamp(0.0, history as f64);
    }

    fn advance(&mut self, dt: f32) -> bool {
        // Keep fractional wheel input in the accumulator, but ease all the way
        // to a whole line so dropping the animation cannot shift the viewport.
        let destination = self.target.round();
        let diff = destination - self.position;
        let previous = self.position;
        self.position = if diff.abs() < 0.02 {
            destination
        } else {
            self.position + diff * (1.0 - (-18.0 * f64::from(dt)).exp())
        };
        self.position != previous
    }

    pub(super) fn fractional_offset(&self) -> f32 {
        (self.position - self.position.ceil()) as f32
    }
}

impl AtlasView {
    /// Keyboard paging: instant, and it wins over any in-flight wheel easing.
    pub(crate) fn scroll(&mut self, lines: i32) {
        self.scroll_anim = None;
        self.scrollbar_opacity = 1.0;
        self.last_scroll_time = std::time::Instant::now();
        if let Some(pane) = self.active_pane_mut() {
            pane.cursor_motion.snap_to(pane.cursor_motion.target_pos);
            pane.session
                .borrow_mut()
                .term
                .scroll_display(Scroll::Delta(lines));
        }
    }

    /// Wheel scrolling: let the display offset glide toward the gesture target
    /// instead of stepping line-by-line (the trackpad "smooth" feel). Deltas
    /// accumulate while the gesture is hot; the motion ticker eases towards it.
    pub(crate) fn scroll_smooth(&mut self, lines: f32, cx: &mut Context<Self>) {
        if lines == 0.0 || !lines.is_finite() {
            return;
        }
        let now = Instant::now();
        self.last_scroll_time = now;
        self.scrollbar_opacity = 1.0;
        let Some(pane) = self.active_pane_mut() else {
            return;
        };
        pane.cursor_motion.snap_to(pane.cursor_motion.target_pos);
        let session = pane.session.clone();
        let (offset, history) = {
            let session = session.borrow();
            (session.term.grid().display_offset(), session.term.history_size())
        };
        let (motion, boost) = match &mut self.scroll_anim {
            Some((bound, motion)) if Rc::ptr_eq(bound, &session) => {
                motion.sync_grid(offset, history);
                let elapsed = now.saturating_duration_since(motion.last_input);
                if elapsed >= SCROLL_GESTURE_GAP && motion.position == motion.target.round() {
                    motion.target = motion.position;
                }
                let boost = match elapsed.as_millis() {
                    0..35 => 1.15,
                    35..65 => 1.05,
                    _ => 1.0,
                };
                (motion, boost)
            }
            _ => {
                let (_, motion) = self.scroll_anim.insert((session, ScrollMotion::new(offset, now)));
                (motion, 1.0)
            }
        };
        motion.last_input = now;
        motion.target = (motion.target + f64::from(lines) * boost).clamp(0.0, history as f64);
        cx.notify();
    }

    pub(super) fn tick_scroll(&mut self, now: Instant, dt: f32) -> bool {
        let Some((session, motion)) = &mut self.scroll_anim else {
            return false;
        };
        let mut session = session.borrow_mut();
        let offset = session.term.grid().display_offset();
        motion.sync_grid(offset, session.term.history_size());
        let moved = motion.advance(dt);
        let delta = motion.position.ceil() as i32 - offset as i32;
        if delta != 0 {
            session.term.scroll_display(Scroll::Delta(delta));
        }
        drop(session);

        if motion.position == motion.target.round()
            && now.saturating_duration_since(motion.last_input) >= SCROLL_GESTURE_GAP
        {
            self.scroll_anim = None;
        }
        if moved {
            self.last_scroll_time = now;
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::{Instant, ScrollMotion};

    #[test]
    fn fractional_wheel_input_eases_to_a_whole_row_in_both_directions() {
        for lines in [-0.65, 0.65] {
            let mut motion = ScrollMotion::new(10, Instant::now());
            motion.target += lines;
            let destination = if lines > 0.0 { 11.0 } else { 9.0 };
            for _ in 0..60 {
                let before = motion.position;
                motion.advance(0.016);
                let step = motion.position - before;
                assert!(step * lines >= 0.0);
                assert!((motion.position - destination).abs() <= (before - destination).abs());
                assert!(step.abs() < 0.26);
            }
            assert_eq!(motion.position, destination);
            assert_eq!(motion.fractional_offset(), 0.0);
        }
    }

    #[test]
    fn new_output_keeps_the_remaining_motion_relative_to_the_viewport() {
        let mut motion = ScrollMotion::new(10, Instant::now());
        motion.position = 10.75;
        motion.target = 13.5;
        motion.sync_grid(15, 80);

        assert_eq!(motion.position, 14.75);
        assert_eq!(motion.target, 17.5);
        assert_eq!(motion.fractional_offset(), -0.25);
    }
}
