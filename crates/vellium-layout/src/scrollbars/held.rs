// SPDX-License-Identifier: MIT
//! Tells which boxes answer the same with another scrollbar.
//!
//! The scrollbars of a box are settled before those of the boxes around it, as what
//! it answers can change what these scroll. For panels in panels that takes a layout
//! of the page for each. But a panel mostly has its size from around it, and what is
//! in it does not reach out of it. The boxes around such a one can go on with the
//! layout that they have.
use rustc_hash::FxHashMap;
use taffy::{Display, RequestedAxis, style::AlignItemsKeyword};

use crate::{
    Id,
    results::Answer,
    tree::{BoxTree, Content},
};

/// What was found out about the boxes around scrollers in one pass.
#[derive(Debug, Default)]
pub(super) struct Held {
    /// Whether the boxes from here to the root go by nothing but the size of what is
    /// in them.
    sizes_only: FxHashMap<Id, bool>,
    /// Whether what a box was asked before it had its height is lost on the way to
    /// the root.
    measured_in_blocks: FxHashMap<Id, bool>,
}

impl Held {
    /// Whether the box around `id` gets the same from it with other scrollbars as in
    /// the last layout. They take their room from the inside of the box, even where it
    /// has less than that.
    pub fn keeps_answer(&mut self, tree: &BoxTree<'_>, id: Id) -> bool {
        let node = &tree[id];
        let Some(full) = node.cache.full.as_deref() else {
            return false;
        };
        node.limits.is_none()
            && node.anchored.is_none()
            && node.style.aspect_ratio.is_none()
            && !tree.anchors.is_used()
            && full.output.oof_candidates.is_empty()
            && std::iter::once(full)
                .chain(&node.cache.sizes)
                .all(has_size_from_around)
            && all_around(tree, id, &mut self.sizes_only, |tree, id, parent| {
                let ignores = |parent| ignores_baselines(tree, parent, id);
                (!tree[id].cache.forgot && parent.is_none_or(ignores)).then_some(false)
            })
            && all_around(
                tree,
                id,
                &mut self.measured_in_blocks,
                |tree, id, parent| {
                    if !tree[id].escapes.percent {
                        return Some(true);
                    }
                    let display = tree[parent?].style.display;
                    matches!(display, Display::Block | Display::FlowRoot).then_some(false)
                },
            )
    }
}

/// Goes from a box to the root for as long as `check` gives `false`. It gives `true`
/// where all is well from there on, and nothing where it is not. `known` has what
/// came of earlier ways.
fn all_around(
    tree: &BoxTree<'_>,
    id: Id,
    known: &mut FxHashMap<Id, bool>,
    check: impl Fn(&BoxTree<'_>, Id, Option<Id>) -> Option<bool>,
) -> bool {
    let mut passed = Vec::new();
    let mut next = Some(id);
    let result = loop {
        let Some(id) = next else {
            break true;
        };
        if let Some(&known) = known.get(&id) {
            break known;
        }
        passed.push(id);
        next = tree.boxes.layout_parent(id);
        match check(tree, id, next) {
            Some(true) => break true,
            Some(false) => {}
            None => break false,
        }
    };
    known.extend(passed.into_iter().map(|id| (id, result)));
    result
}

/// Whether a box was told its size, and has nothing to do with what is beside it.
fn has_size_from_around(answer: &Answer) -> bool {
    let question = &answer.question;
    let known = question.input.known_dimensions;
    let size = answer.output.size;
    // A question for one side takes no note of the other.
    (known.width == Some(size.width) || question.input.axis == RequestedAxis::Vertical)
        && (known.height == Some(size.height) || question.input.axis == RequestedAxis::Horizontal)
        && question.in_block.is_none()
        && question.lines.is_none()
        && question.subgrid.is_none()
        && answer.floats.is_none()
        && answer.used.is_none()
}

/// Whether a box places one in it without a look at the lines in that one.
fn ignores_baselines(tree: &BoxTree<'_>, parent: Id, child: Id) -> bool {
    let style = &tree[parent].style;
    let content = &tree[parent].content;
    matches!(content, Content::Container | Content::Segment(_))
        && match style.display {
            Display::Block | Display::FlowRoot => true,
            Display::Flex | Display::Grid => {
                let align = tree[child].style.align_self.unwrap_or(style.align_items);
                align.keyword != AlignItemsKeyword::Baseline
            }
            Display::None => false,
        }
}
