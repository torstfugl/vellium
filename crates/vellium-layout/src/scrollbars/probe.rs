// SPDX-License-Identifier: MIT
//! Tells whether a long page needs its scrollbar back before all of it is laid
//! out without one.
//!
//! A page that is locked while a menu is open gets its scrollbar back when that
//! closes. The layout without the scrollbar is only there to find that the page is
//! too long, and lays out every block at a width that none of them keeps. The
//! first blocks show the same, since nothing after a block in the flow can move it
//! up.
use taffy::Overflow;
use vellium_types::fragment::FragmentKind;

use crate::{
    Id,
    reach::is_transformed,
    tree::{BoxTree, Content, exceeds},
};

/// The boxes looked at for a long stack.
const MOST: usize = 64;

/// Whether what is in a box starts at its top, one after the other, and all of it
/// counts for what the page scrolls.
fn flows(tree: &BoxTree<'_>, id: Id) -> bool {
    let node = &tree[id];
    let style = &node.style;
    let is_viewport = node.kind == FragmentKind::Viewport;
    matches!(node.content, Content::Container)
        && matches!(
            style.display,
            taffy::Display::Block | taffy::Display::FlowRoot
        )
        && style.position == taffy::Position::Static
        && !style.float.is_floated()
        && style.align_content.keyword == taffy::style::AlignContentKeyword::Normal
        && (is_viewport || [style.overflow.x, style.overflow.y] == [Overflow::Visible; 2])
        && node.clamps.is_none()
        && node.movers.is_empty()
        && !is_transformed(node)
        && (node.css.as_ref()).is_none_or(|css| {
            crate::css::effective_contain(css).is_empty() && !css.writing_mode.is_vertical()
        })
}

/// The first long stack of the page.
fn find_stack(tree: &BoxTree<'_>, root: Id) -> Option<Id> {
    let mut pending = vec![root];
    for _ in 0..MOST {
        let id = pending.pop()?;
        if !flows(tree, id) {
            continue;
        }
        if tree[id].stack.is_some() {
            return Some(id);
        }
        pending.extend(tree[id].children.iter().rev().take(MOST));
    }
    None
}

/// How far down a box in the viewport starts.
fn top_of(tree: &BoxTree<'_>, id: Id) -> f32 {
    let around = std::iter::successors(Some(id), |&id| tree[id].parent);
    around.map(|id| tree[id].layout.location.y).sum()
}

/// Takes the segments that start further down than `end` out of a stack, and out of
/// those that reach there. Gives the lists they were in.
fn cut_below(tree: &mut BoxTree<'_>, stack: Id, end: f32) -> Vec<(Id, Vec<Id>)> {
    let mut lists = Vec::new();
    let (mut around, mut top) = (stack, top_of(tree, stack));
    loop {
        let list = list_of(tree, around).clone();
        // Where they were tells about how many are enough.
        let starts = |item: Id, tree: &BoxTree<'_>| top + tree[item].layout.location.y;
        let below = list.iter().position(|&item| starts(item, tree) > end);
        let count = below.unwrap_or(list.len()).max(1);
        let last = list[count - 1];
        if count < list.len() {
            list_of(tree, around).truncate(count);
            lists.push((around, list));
        }
        let has_segments = |id: Id, tree: &BoxTree<'_>| {
            let first = tree[id].children.first();
            tree.is_segment(id) && first.is_some_and(|&first| tree.is_segment(first))
        };
        if !has_segments(last, tree) {
            return lists;
        }
        (around, top) = (last, starts(last, tree));
    }
}

/// The segments of a stack or in another segment.
fn list_of<'a>(tree: &'a mut BoxTree<'_>, id: Id) -> &'a mut Vec<Id> {
    if tree.is_segment(id) {
        &mut tree[id].children
    } else {
        tree.segments_of(id)
    }
}

/// Whether the page is higher than the viewport, if its first part shows that. The
/// boxes around that part have to be laid out again after this.
pub(super) fn is_longer(
    tree: &mut BoxTree<'_>,
    root: Id,
    height: f32,
    lay_out: impl Fn(&mut BoxTree<'_>),
) -> bool {
    let Some(stack) = find_stack(tree, root) else {
        return false;
    };
    let lists = cut_below(tree, stack, 1.5 * height);
    if lists.is_empty() {
        return false;
    }
    for &(id, _) in &lists {
        tree.boxes.invalidate(id);
    }
    lay_out(tree);
    if tree[stack].stack.is_none() {
        // Its blocks do not work out in segments, so the rest of those goes too.
        for (_, all) in lists {
            tree.remove_segments(stack, all);
        }
        return false;
    }
    let top = top_of(tree, stack);
    let is_longer = tree.layout_children(stack).iter().any(|&item| {
        let node = &tree[item];
        let Content::Segment(segment) = &node.content else {
            return false;
        };
        let bottom = top + node.layout.location.y + segment.far.bottom;
        segment.far.right > 0.0 && exceeds(0.0, bottom, height, 0.0)
    });
    for (id, all) in lists {
        *list_of(tree, id) = all;
        tree.boxes.invalidate(id);
        tree.boxes.mark_stale(id);
    }
    is_longer
}
