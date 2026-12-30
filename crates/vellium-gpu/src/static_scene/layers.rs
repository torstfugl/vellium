// SPDX-License-Identifier: MIT
//! Which child groups of an effect are drawn into one texture together.

use super::{
    instances::Batch,
    tiles::{PixelRect, intersection},
};

/// A child group that only needs its opacity and its clip applied.
pub(super) struct Layer<'a> {
    pub batches: &'a [Batch],
    /// What draws its mask, if it has one.
    pub cut: Option<&'a [Batch]>,
    /// The only pixels the group draws.
    pub area: PixelRect,
    pub opacity: f32,
    pub mask: Option<u32>,
}

pub(super) enum Step<'a> {
    /// Items that belong to the group itself.
    Draw(&'a [Batch]),
    /// The layer at this index.
    Composite(usize),
}

/// Part of a group that takes one pass over its target. The layers it
/// composites share a texture at the places they have on screen. Direct3D 12
/// drivers keep the memory of the longest list of passes they have seen, so
/// a page that fades in many boxes must not take a few passes for each.
#[derive(Default)]
pub(super) struct Round<'a> {
    pub layers: Vec<Layer<'a>>,
    pub steps: Vec<Step<'a>>,
}

impl<'a> Round<'a> {
    pub fn has_room(&self, area: PixelRect) -> bool {
        self.layers
            .iter()
            .all(|layer| intersection(layer.area, area).is_none())
    }

    pub fn composite(&mut self, layer: Layer<'a>) {
        self.steps.push(Step::Composite(self.layers.len()));
        self.layers.push(layer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(area: PixelRect) -> Layer<'static> {
        Layer {
            batches: &[],
            cut: None,
            area,
            opacity: 0.5,
            mask: None,
        }
    }

    #[test]
    fn a_round_takes_layers_that_share_no_pixel() {
        let mut round = Round::default();
        for row in 0..40 {
            let area = [10, row * 20, 100, 20];
            assert!(round.has_room(area));
            round.composite(layer(area));
        }
        assert!(!round.has_room([109, 799, 5, 5]));
        assert!(round.has_room([110, 0, 5, 800]));
        assert_eq!(round.steps.len(), 40);
        assert!(matches!(round.steps[39], Step::Composite(39)));
    }
}
