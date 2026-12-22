// SPDX-License-Identifier: MIT
//! When a window's render thread gives GPU memory back.
//!
//! A window keeps textures it drew effects, icons and scrolling with, and
//! Vello's pooled buffers. The first are quick to make again and go soon after
//! the last drawn frame. The frame on screen stays, since presenting it holds
//! its memory anyway. Frame ticks do not count, since an app can keep a rAF
//! loop running that changes nothing on screen. Vello takes about 80 ms to
//! build again, so it goes once no path or canvas has needed it for a while,
//! whatever else is drawn. A window the system reports hidden or occluded gives
//! the textures back at once and Vello after a short wait, since nothing can be
//! seen to need them.

use std::time::{Duration, Instant};

use vellium_gpu::{StaticRenderer, Trim};
use vellium_types::host::WindowVisibility;

/// Nothing drawn for this long before the textures go.
const TILES_DELAY: Duration = Duration::from_secs(5);

/// Vello unused for this long before it goes. Longer than a pause to read or
/// think in a drawing app.
const VELLO_DELAY: Duration = Duration::from_secs(20);

/// The same in a window that is hidden or occluded. Short enough to matter,
/// long enough that switching away and straight back costs nothing.
const HIDDEN_VELLO_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) struct IdleTrim {
    last_drawn: Instant,
    /// When the window stopped being visible, while it is not.
    hidden_since: Option<Instant>,
    /// Something was drawn since the tiles were last given back.
    holds_tiles: bool,
}

impl IdleTrim {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            last_drawn: now,
            hidden_since: None,
            holds_tiles: true,
        }
    }

    /// The window's visibility changed. Returns what to give back at once:
    /// the tiles, on the change from visible to hidden or occluded.
    pub(crate) fn visibility(
        &mut self,
        now: Instant,
        visibility: WindowVisibility,
    ) -> Option<Trim> {
        match visibility {
            WindowVisibility::Visible => {
                self.hidden_since = None;
                None
            }
            WindowVisibility::Hidden | WindowVisibility::Occluded => {
                if self.hidden_since.is_some() {
                    return None;
                }
                self.hidden_since = Some(now);
                self.holds_tiles = false;
                Some(Trim::Tiles)
            }
        }
    }

    /// The render thread handled a frame tick. Only one that drew the scene
    /// again counts as activity.
    pub(crate) fn frame(&mut self, now: Instant, drew: bool) {
        if drew {
            self.last_drawn = now;
            self.holds_tiles = true;
        }
    }

    /// When the thread must wake to trim, or `None` with nothing left to give
    /// back. `vello_used` is [`StaticRenderer::vello_used`].
    pub(crate) fn deadline(&self, vello_used: Option<Instant>) -> Option<Instant> {
        [self.tiles_deadline(), self.vello_deadline(vello_used)]
            .into_iter()
            .flatten()
            .min()
    }

    fn tiles_deadline(&self) -> Option<Instant> {
        self.holds_tiles.then(|| self.last_drawn + TILES_DELAY)
    }

    fn vello_deadline(&self, vello_used: Option<Instant>) -> Option<Instant> {
        vello_used.map(|used| match self.hidden_since {
            Some(since) => used.max(since) + HIDDEN_VELLO_DELAY,
            None => used + VELLO_DELAY,
        })
    }

    /// What to give back now, one at a time.
    fn due(&mut self, now: Instant, vello_used: Option<Instant>) -> Option<Trim> {
        let passed = |deadline: Option<Instant>| deadline.is_some_and(|at| now >= at);
        if passed(self.tiles_deadline()) {
            self.holds_tiles = false;
            Some(Trim::Tiles)
        } else {
            passed(self.vello_deadline(vello_used)).then_some(Trim::Vello)
        }
    }

    /// Gives back everything that is due.
    pub(crate) fn run(&mut self, now: Instant, scene: &mut StaticRenderer) {
        while let Some(level) = self.due(now, scene.vello_used()) {
            scene.trim(level);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn tiles_go_once_after_the_last_drawn_frame() {
        let start = Instant::now();
        let mut idle = IdleTrim::new(start);
        assert_eq!(idle.deadline(None), Some(at(start, 5)));
        idle.frame(at(start, 4), true);
        assert_eq!(idle.due(at(start, 5), None), None);
        assert_eq!(idle.due(at(start, 9), None), Some(Trim::Tiles));
        assert_eq!(idle.deadline(None), None);
        assert_eq!(idle.due(at(start, 600), None), None);
        idle.frame(at(start, 700), true);
        assert_eq!(idle.deadline(None), Some(at(start, 705)));
    }

    #[test]
    fn ticks_that_draw_nothing_do_not_postpone_the_trim() {
        let start = Instant::now();
        let mut idle = IdleTrim::new(start);
        idle.frame(at(start, 4), false);
        assert_eq!(idle.due(at(start, 5), None), Some(Trim::Tiles));
        // Nor do they arm it again.
        idle.frame(at(start, 6), false);
        assert_eq!(idle.deadline(None), None);
    }

    #[test]
    fn vello_goes_when_unused_even_while_other_things_are_drawn() {
        let start = Instant::now();
        let mut idle = IdleTrim::new(start);
        let used = Some(at(start, 2));
        for second in 1..22 {
            idle.frame(at(start, second), true);
            assert_eq!(idle.due(at(start, second), used), None);
        }
        assert_eq!(idle.due(at(start, 22), used), Some(Trim::Vello));
        assert_eq!(idle.deadline(None), Some(at(start, 26)));
    }

    #[test]
    fn a_window_that_turns_hidden_gives_tiles_now_and_vello_soon() {
        let start = Instant::now();
        let mut idle = IdleTrim::new(start);
        let used = Some(at(start, 10));
        idle.frame(at(start, 19), true);
        assert_eq!(
            idle.visibility(at(start, 20), WindowVisibility::Occluded),
            Some(Trim::Tiles)
        );
        // Becoming hidden as well changes nothing.
        assert_eq!(
            idle.visibility(at(start, 22), WindowVisibility::Hidden),
            None
        );
        assert_eq!(idle.deadline(used), Some(at(start, 25)));
        assert_eq!(idle.due(at(start, 24), used), None);
        assert_eq!(idle.due(at(start, 25), used), Some(Trim::Vello));
        // A canvas drawn in the background keeps it for as long as it draws.
        assert_eq!(idle.deadline(Some(at(start, 40))), Some(at(start, 45)));
    }

    #[test]
    fn showing_the_window_again_cancels_the_early_trim() {
        let start = Instant::now();
        let mut idle = IdleTrim::new(start);
        let used = Some(at(start, 18));
        idle.visibility(at(start, 20), WindowVisibility::Hidden);
        assert_eq!(
            idle.visibility(at(start, 23), WindowVisibility::Visible),
            None
        );
        assert_eq!(idle.deadline(used), Some(at(start, 38)));
        // The next hide starts its own wait.
        assert_eq!(
            idle.visibility(at(start, 30), WindowVisibility::Occluded),
            Some(Trim::Tiles)
        );
        assert_eq!(idle.deadline(used), Some(at(start, 35)));
    }
}
