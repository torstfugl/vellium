// SPDX-License-Identifier: MIT
//! What an update no longer needs. Freeing the boxes of a long list takes about as
//! long as making them, so that waits until the document has nothing else to do.
use crate::{inline::LineVariant, tree::BoxNode};

/// Fewer are freed at once.
const FEW: usize = 64;

/// More than this many boxes, or lines, would hold on to too much memory.
const MOST: usize = 16_384;

/// How many go between two looks at the clock.
const PART: usize = 32;

#[derive(Debug, Default)]
pub(crate) struct Leftovers {
    #[expect(clippy::vec_box, reason = "the boxes are on the heap already")]
    boxes: Vec<Box<BoxNode>>,
    pub lines: Vec<LineVariant>,
}

impl Leftovers {
    fn len(&self) -> usize {
        self.boxes.len() + self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Makes room before an update of a document with this many boxes. What is
    /// left from others never gets to be much next to it.
    pub fn start(&mut self, boxes: usize) {
        if 2 * self.len() > boxes {
            *self = Self::default();
        }
    }

    pub fn keep(&mut self, node: Box<BoxNode>) {
        if self.boxes.len() < MOST {
            self.boxes.push(node);
        }
    }

    pub fn finish(&mut self) {
        self.lines.truncate(MOST);
        if self.len() < FEW {
            self.boxes.clear();
            self.lines.clear();
        }
    }

    /// Frees some of it.
    pub fn free_part(&mut self) {
        for _ in 0..PART {
            self.boxes.pop();
            self.lines.pop();
        }
        if self.is_empty() {
            *self = Self::default();
        }
    }
}
