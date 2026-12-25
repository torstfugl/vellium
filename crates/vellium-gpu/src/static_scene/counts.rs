// SPDX-License-Identifier: MIT
//! What a frame's draw did, for `VELLIUM_ENGINE_TIMINGS`.

use std::{cell::Cell, fmt};

use vellium_types::render::FrameId;

use super::tiles::{PixelRect, TileStats, size};

/// The work since the counts were last taken. Pixels are device pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct DrawCounts {
    /// Quads that touch what is drawn, once for each area they are drawn in.
    pub quads: u64,
    /// Pixels in those quads and in the passes of effects.
    pub filled: u64,
    /// Those of the quads that go through a clip in the shader.
    pub clipped: u64,
}

/// Counts only when the engine's timings are printed.
#[derive(Debug)]
pub(super) struct Counter(Option<Cell<DrawCounts>>);

impl Counter {
    pub fn from_env() -> Self {
        let on = std::env::var_os("VELLIUM_ENGINE_TIMINGS").is_some_and(|value| value == "1");
        Self(on.then(Cell::default))
    }

    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }

    pub fn add(&self, more: DrawCounts) {
        if let Some(cell) = &self.0 {
            let counts = cell.get();
            cell.set(DrawCounts {
                quads: counts.quads + more.quads,
                filled: counts.filled + more.filled,
                clipped: counts.clipped + more.clipped,
            });
        }
    }

    pub fn take(&self) -> Option<DrawCounts> {
        self.0.as_ref().map(Cell::take)
    }
}

/// One line for a frame that was drawn over the last one.
pub(super) struct FrameCounts {
    pub frame: FrameId,
    pub window: [u32; 2],
    pub drawn: u64,
    pub moved: u64,
    pub tiles: TileStats,
    pub draw: DrawCounts,
}

impl FrameCounts {
    pub fn pixels(areas: impl IntoIterator<Item = PixelRect>) -> u64 {
        areas.into_iter().map(size).sum()
    }
}

impl fmt::Display for FrameCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "vellium-gpu counts frame={} window={} drawn={} moved={} tiles_drawn={} \
             tiles_moved={} tiles_kept={} quads={} filled={} clipped={}",
            self.frame.0,
            u64::from(self.window[0]) * u64::from(self.window[1]),
            self.drawn,
            self.moved,
            self.tiles.rasterized,
            self.tiles.shifted,
            self.tiles.reused,
            self.draw.quads,
            self.draw.filled,
            self.draw.clipped,
        )
    }
}
