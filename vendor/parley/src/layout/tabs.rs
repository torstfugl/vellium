// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Vellium: the tab stops of a line, as Chromium places them.

use crate::TabSize;

/// What the distance between tab stops depends on besides the [`TabSize`] of the tab.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TabStops {
    /// The advance of a space in the first available font of the root style, if the text has tabs.
    pub(crate) space: f32,
    /// The word spacing of the paragraph.
    pub(crate) word_spacing: f32,
    /// The letter spacing of the paragraph.
    pub(crate) letter_spacing: f32,
}

impl TabStops {
    /// How far a tab at `x` reaches, from the start of the line with its indent.
    pub(crate) fn advance(self, size: TabSize, x: f32) -> f32 {
        let distance = match size {
            TabSize::Spaces(count) => {
                count * (self.space + self.word_spacing + self.letter_spacing)
            }
            TabSize::Length(length) => length,
        };
        let distance = if distance == 0.0 {
            self.letter_spacing
        } else {
            distance
        };
        if distance <= 0.0 {
            return 0.0;
        }
        let advance = distance - x % distance;
        // A tab is at least half as wide as a space, so that it can be seen.
        if advance < self.space / 2.0 {
            advance + distance
        } else {
            advance
        }
    }
}
