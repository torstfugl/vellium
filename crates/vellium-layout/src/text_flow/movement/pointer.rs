// SPDX-License-Identifier: MIT
use super::{Edge, Flows, Geometry, Navigation, WordKind};
use vellium_types::engine::{Affinity, CaretPosition, HitSelection, PointerUnit};

impl Flows {
    /// The position Chromium gives a caret that a press puts there.
    pub(crate) fn canonical_caret(
        &mut self,
        geometry: &Geometry<'_>,
        caret: CaretPosition,
        whole: bool,
    ) -> CaretPosition {
        let reach = (!whole).then_some(super::NEAR);
        self.navigate(geometry, &[(caret.node, caret.offset)], reach, |nav| {
            Some(nav.canonical(geometry.document, caret))
        })
        .unwrap_or(caret)
    }

    /// A word click expands the insertion position to the segment on its
    /// right in DOM order. A paragraph click includes its terminating break.
    pub(crate) fn enclosing_unit(
        &mut self,
        geometry: &Geometry<'_>,
        caret: CaretPosition,
        unit: PointerUnit,
        host: Option<vellium_types::NodeId>,
        whole: bool,
    ) -> Option<HitSelection> {
        let reach = (!whole).then_some(super::REACH);
        self.navigate(geometry, &[(caret.node, caret.offset)], reach, |nav| {
            nav.enclosing(geometry, caret, unit, host)
        })
    }
}

impl Navigation {
    fn enclosing(
        &self,
        geometry: &Geometry<'_>,
        caret: CaretPosition,
        unit: PointerUnit,
        host: Option<vellium_types::NodeId>,
    ) -> Option<HitSelection> {
        let units = |i| self.unit(i);
        let rank = self
            .order
            .point(geometry.document, (caret.node, caret.offset))?;
        let eligible = |i: usize| {
            i < self.units.len() && {
                let u = units(i);
                if host.is_some() {
                    u.host == host
                } else {
                    u.selectable
                }
            }
        };
        let next = self.search(|u| u.hi <= rank);
        let prev = self.search(|u| u.lo < rank).checked_sub(1);
        let previous = prev.filter(|&i| eligible(i));
        let following = eligible(next).then_some(next);
        let previous_edge = previous.filter(|&i| units(i).hi == rank);
        let pos = |i, end| self.position(Edge { index: i, end });
        let block_break = |i: usize, j: usize| {
            let block = units(j).block;
            if units(i).block == block {
                return None;
            }
            // A block transition selects up to the beginning of the next
            // paragraph, including the implicit newline copied by Chromium.
            Some(CaretPosition {
                node: block,
                offset: 0,
                affinity: Affinity::Downstream,
            })
        };
        let paragraph_end = previous_edge
            .zip(following)
            .and_then(|(i, j)| block_break(i, j).map(|end| (i, end)));
        if matches!(unit, PointerUnit::Word | PointerUnit::WordAndSpaces)
            && let Some((i, end)) = paragraph_end
        {
            return Some(HitSelection {
                start: pos(i, true),
                end,
            });
        }
        // A caret in an empty block has no word or paragraph on this line.
        // A double click there must not expand into an adjacent block.
        let block = super::selectability::block(geometry.document, caret.node);
        let following = following.filter(|&i| units(i).block == block);
        let previous = previous.filter(|&i| units(i).block == block);
        let i = if let Some((i, _)) = paragraph_end {
            Some(i)
        } else if caret.affinity == Affinity::Upstream {
            previous_edge.or(following)
        } else {
            following.or(previous)
        }?;
        let same = |j: usize| {
            eligible(j) && units(j).flow == units(i).flow && units(j).block == units(i).block
        };
        let mut first = i;
        let mut last = i;
        match unit {
            PointerUnit::Character => {
                return Some(HitSelection {
                    start: caret,
                    end: caret,
                });
            }
            PointerUnit::Word | PointerUnit::WordAndSpaces => {
                let in_word = |j: usize| {
                    same(j)
                        && units(j).word == units(i).word
                        && !units(j).newline
                        && !units(i).newline
                };
                while first > 0 && in_word(first - 1) {
                    first -= 1;
                }
                while in_word(last + 1) {
                    last += 1;
                }
                let space =
                    |j: usize| same(j) && units(j).kind == WordKind::Space && !units(j).newline;
                while unit == PointerUnit::WordAndSpaces && !units(last).newline && space(last + 1)
                {
                    last += 1;
                }
            }
            PointerUnit::Paragraph => {
                while first > 0 && same(first - 1) && !units(first - 1).newline {
                    first -= 1;
                }
                while !units(last).newline && same(last + 1) {
                    last += 1;
                }
            }
        }
        let mut end = pos(last, true);
        if unit == PointerUnit::Paragraph
            && !units(last).newline
            && eligible(last + 1)
            && let Some(boundary) = block_break(last, last + 1)
        {
            end = boundary;
        }
        Some(HitSelection {
            start: pos(first, false),
            end,
        })
    }
}
