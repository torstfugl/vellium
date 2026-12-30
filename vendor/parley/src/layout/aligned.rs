// Copyright 2026 the Vellium Authors
// SPDX-License-Identifier: MIT

//! Vellium: inline boxes that their line places by all that is in them on it.
//!
//! These are the boxes in the middle or at an edge of the text around them, or at an edge of
//! the line. Text and boxes name theirs in [`VerticalAlign::group`]. Each one is an aligned
//! subtree of its own, whose extents are known once the line is complete.

use alloc::vec::Vec;

use smallvec::SmallVec;

use super::data::AlignedSubtreeOffset;
use super::line_break::{Extents, SubtreeExtents};
use crate::{AlignmentBaseline, BaselineShift, VerticalAlign};

/// Tells the ids of groups from the indices of styles.
pub(crate) const GROUP: u32 = 1 << 31;

/// The aligned subtree of the group that something is in.
pub(crate) fn in_group(align: VerticalAlign) -> Option<u32> {
    (align.group != 0).then_some(align.group | GROUP)
}

/// An inline box that its line places by all that is in it there.
#[derive(Clone, Debug, PartialEq)]
pub struct AlignedGroup {
    /// Larger than that of the group around it, and not zero.
    pub id: u32,
    /// How it aligns with the text around it. `group` is the one around it, and a length raises
    /// it from there.
    pub align: VerticalAlign,
    /// How far the box itself reaches above and below its baseline, with its line height.
    pub line: [f32; 2],
    /// How far its text reaches above and below its baseline.
    pub text: [f32; 2],
    /// How far the text around it is above the group that is in. As in Chromium, one at an edge
    /// of the line is that far from there.
    pub lifted: f32,
    /// The ascent, the descent and the x-height of the text around it.
    pub around: [f32; 3],
}

impl AlignedGroup {
    /// How far its baseline is above that of the group around it, for a content that reaches
    /// this far from its own. That is only known for one that is not at an edge of the line.
    pub fn raised(&self, [over, under]: [f32; 2]) -> f32 {
        let [ascent, descent, x_height] = self.around;
        let shift = match self.align.shift {
            BaselineShift::Length(shift) => shift,
            _ => 0.,
        };
        shift
            + match self.align.alignment {
                AlignmentBaseline::Middle => (x_height - over + under) / 2.,
                AlignmentBaseline::TextTop => ascent - over,
                AlignmentBaseline::TextBottom => under - descent,
                _ => 0.,
            }
    }
}

/// A group on a line, or the line itself.
struct Placed<'a> {
    group: Option<&'a AlignedGroup>,
    extents: SubtreeExtents,
    /// The heights of what is at its top and its bottom.
    edges: [f32; 2],
    /// Where it is among the others, and how far it is above that one.
    around: usize,
    raised: f32,
}

/// Places the groups on a line. `extents` are those of the root with the heights of the boxes
/// at the top and the bottom of the line, and become those of the line.
pub(crate) fn place_groups(
    groups: &[AlignedGroup],
    subtrees: &[SubtreeExtents],
    extents: &mut SubtreeExtents,
    edges: [f32; 2],
    offsets: &mut Vec<AlignedSubtreeOffset>,
) {
    let find = |id: u32| {
        let index = groups.binary_search_by_key(&id, |group| group.id).ok()?;
        Some(&groups[index])
    };
    let mut placed: SmallVec<[Placed<'_>; 4]> = SmallVec::new();
    placed.push(Placed {
        group: None,
        extents: *extents,
        edges,
        around: 0,
        raised: 0.,
    });
    let id_of = |placed: &Placed<'_>| placed.group.map_or(0, |group| group.id);
    for subtree in subtrees {
        let mut group = find(subtree.root & !GROUP);
        while let Some(found) = group {
            if placed.iter().any(|other| id_of(other) == found.id) {
                break;
            }
            placed.push(Placed {
                group,
                extents: SubtreeExtents::new(found.id | GROUP),
                edges: [0.; 2],
                around: 0,
                raised: 0.,
            });
            group = find(found.align.group);
        }
    }
    placed.sort_unstable_by_key(id_of);
    for subtree in subtrees {
        let same = |other: &&mut Placed<'_>| other.extents.root == subtree.root;
        if let Some(found) = placed.iter_mut().find(same) {
            found.extents = *subtree;
        }
    }

    for index in (0..placed.len()).rev() {
        let (before, rest) = placed.split_at_mut(index);
        let this = &mut rest[0];
        let line = &mut this.extents.line_box;
        if let Some(group) = this.group {
            line.add(0., group.line[0], group.line[1]);
            let [ascent, descent] = group.text;
            this.extents.content_box.add(0., ascent, descent);
        }
        *line = line.or_zero();
        line.under = line.under.max(this.edges[0] - line.over);
        line.over = line.over.max(this.edges[1] - line.under);
        let Some(group) = this.group else {
            continue;
        };
        let line = *line;
        let find_before = |id: u32| before.iter().position(|other| id_of(other) == id);
        if group.align.is_line_relative() {
            // It is at the edge of the next one around it that is at an edge, or of the line.
            let mut id = group.align.group;
            while let Some(found) = find(id).filter(|group| !group.align.is_line_relative()) {
                id = found.align.group;
            }
            this.around = find_before(id).unwrap_or(0);
            let edge = usize::from(group.align.shift == BaselineShift::Bottom);
            let height = &mut before[this.around].edges[edge];
            *height = height.max(line.over + line.under);
        } else {
            this.around = find_before(group.align.group).unwrap_or(0);
            this.raised = group.raised([line.over, line.under]);
            let around = &mut before[this.around].extents;
            around.line_box.add(this.raised, line.over, line.under);
            let text = this.extents.content_box;
            around.content_box.add(this.raised, text.over, text.under);
        }
    }

    for index in 1..placed.len() {
        let (before, rest) = placed.split_at_mut(index);
        let this = &mut rest[0];
        let around = &before[this.around];
        let parent = this.group.map_or(0, |group| group.align.group);
        let parent = before.iter().find(|other| id_of(other) == parent);
        let lifted = parent.map_or(0., |parent| parent.raised - around.raised)
            + this.group.map_or(0., |group| group.lifted);
        let (line, outer) = (this.extents.line_box, around.extents.line_box);
        let raised = match this.group.map(|group| group.align.shift) {
            Some(BaselineShift::Top) => outer.over - line.over + lifted,
            Some(BaselineShift::Bottom) => line.under - outer.under + lifted,
            _ => this.raised,
        };
        this.raised = around.raised + raised;
        offsets.push(AlignedSubtreeOffset {
            root: this.extents.root,
            baseline_offset: this.raised,
        });
    }
    *extents = placed[0].extents;
}
