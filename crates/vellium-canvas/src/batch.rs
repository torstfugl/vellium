// SPDX-License-Identifier: MIT
//! What the draws waiting in one Vello scene take from its fixed pools. A scene
//! that outgrows a pool renders blank or loses images, and Vello reports no
//! error, so the batch is rendered before that.

use vello::kurbo::Rect;

/// Vello has room for 2^21 path tiles and 2^23 words of tile commands. A path
/// that covers a tile writes up to 8 words there.
const MAX_TILES: f64 = (1 << 19) as f64;
/// A quarter of Vello's largest image atlas, because packing wastes room.
const MAX_TEXELS: u64 = 1 << 24;

#[derive(Debug, Default)]
pub struct Batch {
    tiles: f64,
    texels: u64,
}

impl Batch {
    /// Counts an image that the scene draws.
    pub fn add_image(&mut self, width: u32, height: u32) {
        self.texels += u64::from(width) * u64::from(height);
    }

    /// Counts [`tiles`] of a path.
    pub fn add_tiles(&mut self, tiles: f64) {
        self.tiles += tiles;
    }

    /// Whether so many more tiles can be too much.
    pub fn is_full(&self, next_tiles: f64) -> bool {
        self.tiles + next_tiles > MAX_TILES || self.texels > MAX_TEXELS
    }
}

/// The 16 pixel tiles that a path with these bounds touches.
pub fn tiles(bounds: Rect) -> f64 {
    let bounds = bounds.abs();
    (bounds.width() / 16.0 + 2.0) * (bounds.height() / 16.0 + 2.0)
}
