// SPDX-License-Identifier: MIT
//! Finds the changes to a long stack's child list that can go into its
//! segments without building the stack's own box again.
use std::collections::HashSet;

use style::{
    computed_values::white_space_collapse::T as Collapse, values::specified::box_::DisplayOutside,
};
use vellium_mirror::{ChildChanges, Document};
use vellium_types::NodeId;

use crate::{
    Id,
    boxes::{Principals, counts_items},
    inline,
    tree::{Boxes, Content},
};

/// Past this many separate places, building the stack again does less.
const MAX_PLACES: usize = 64;

/// Why a change to a long stack's child list builds the stack again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpliceFallback {
    /// Markers count the items before them.
    Numbered,
    /// The stack is a list item, a fieldset, a shadow host or a slot.
    ParentKind,
    /// A child is not a block in the flow, such as text or an inline box.
    ChildKind,
    /// The change is beside a line, an anonymous table or a generated box.
    Neighbor,
    ManyPlaces,
    /// The stack changed itself too.
    ParentChanged,
}

impl SpliceFallback {
    pub const ALL: [Self; 6] = [
        Self::Numbered,
        Self::ParentKind,
        Self::ChildKind,
        Self::Neighbor,
        Self::ManyPlaces,
        Self::ParentChanged,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Numbered => "numbered",
            Self::ParentKind => "parent_kind",
            Self::ChildKind => "child_kind",
            Self::Neighbor => "neighbor",
            Self::ManyPlaces => "many_places",
            Self::ParentChanged => "parent_changed",
        }
    }
}

/// Boxes to take out of a stack, and elements to build boxes for.
#[derive(Debug)]
pub(crate) struct Splice {
    pub stack: Id,
    pub removed: Vec<Id>,
    /// Elements in a row, and the kept box they come after, if any.
    pub inserted: Vec<(Option<Id>, Vec<NodeId>)>,
}

/// The splice for changes to the children of the element with the box
/// `stack`, unless they can reach other boxes than those of the children.
pub(crate) fn plan(
    document: &Document,
    boxes: &Boxes,
    principals: &Principals,
    stack: Id,
    changes: &ChildChanges,
) -> Result<Splice, SpliceFallback> {
    let node = &boxes[stack];
    let parent = node.owner;
    let Some(css) = &node.css else {
        return Err(SpliceFallback::ParentKind);
    };
    if node.hangs_marker
        || !matches!(node.content, Content::Container)
        || css.get_display().is_list_item()
        || document.shadow_root(parent).is_some()
        || document.is_slot(parent)
        || document.html_element(parent) == Some("fieldset")
    {
        return Err(SpliceFallback::ParentKind);
    }
    if node.stack.as_ref().is_some_and(|stack| stack.numbered) {
        return Err(SpliceFallback::Numbered);
    }
    let collapsing = css.get_inherited_text().white_space_collapse == Collapse::Collapse;
    // The box of a child, where that is an item of the stack.
    let item = |node: NodeId| {
        let id = *principals.get(&node)?;
        (boxes.get(id)?.parent == Some(stack)).then_some(id)
    };
    // Lines, anonymous tables and generated boxes can take in what comes to
    // lie beside them.
    let stands_alone = |id: Option<Id>| {
        id.is_none_or(|id| {
            principals
                .get(&boxes[id].owner)
                .is_some_and(|&own| own == id)
        })
    };
    let has_no_box = |node: NodeId| {
        if document.is_text(node) {
            return collapsing && document.text(node).is_some_and(inline::collapses);
        }
        document
            .computed_style(node)
            .is_none_or(|css| css.get_display().is_none())
    };
    let makes_item = |node: NodeId| {
        document.html_element(node) != Some("br")
            && document.computed_style(node).is_some_and(|css| {
                css.get_display().outside() == DisplayOutside::Block
                    && !css.get_box().position.is_absolutely_positioned()
            })
    };

    let removed: Vec<_> = changes
        .removed
        .iter()
        .map(|&node| item(node))
        .collect::<Option<_>>()
        .ok_or(SpliceFallback::ChildKind)?;
    let gone: HashSet<_> = removed.iter().copied().collect();
    let mut places = 0;
    for &id in &removed {
        let [before, after] = [false, true].map(|forward| boxes.beside(id, forward));
        if !stands_alone(before) || !stands_alone(after) {
            return Err(SpliceFallback::Neighbor);
        }
        places += usize::from(before.is_none_or(|before| !gone.contains(&before)));
    }
    let mut inserted = Vec::new();
    let mut seen = HashSet::new();
    for &node in &changes.inserted {
        if seen.contains(&node) {
            continue;
        }
        let mut first = node;
        let mut after = None;
        while let Some(before) = document.previous_sibling(first) {
            if !changes.inserted.contains(&before) {
                after = item(before);
                if after.is_some() {
                    break;
                }
                if !has_no_box(before) {
                    return Err(SpliceFallback::Neighbor);
                }
            }
            first = before;
        }
        let mut elements = Vec::new();
        let mut next = Some(first);
        while let Some(node) = next {
            if changes.inserted.contains(&node) {
                seen.insert(node);
                if makes_item(node) {
                    if document
                        .computed_style(node)
                        .is_some_and(|css| counts_items(&css))
                    {
                        return Err(SpliceFallback::Numbered);
                    }
                    elements.push(node);
                } else if !has_no_box(node) {
                    return Err(SpliceFallback::ChildKind);
                }
            } else if item(node).is_some() {
                break;
            } else if !has_no_box(node) {
                return Err(SpliceFallback::Neighbor);
            }
            next = document.next_sibling(node);
        }
        let following = match after {
            Some(after) => boxes.beside(after, true),
            None => boxes[stack].children.first().copied(),
        };
        if !stands_alone(following) {
            return Err(SpliceFallback::Neighbor);
        }
        if !elements.is_empty() {
            inserted.push((after, elements));
        }
    }
    if places + inserted.len() > MAX_PLACES {
        return Err(SpliceFallback::ManyPlaces);
    }
    Ok(Splice {
        stack,
        removed,
        inserted,
    })
}

/// Takes boxes out of a list. Neighbours go together, so that a long run of
/// them is one search and one move.
pub(crate) fn take_out(list: &mut Vec<Id>, removed: &[Id]) {
    let mut left: HashSet<_> = removed.iter().copied().collect();
    for id in removed {
        if !left.remove(id) {
            continue;
        }
        let mut start = position(list, *id);
        let mut end = start + 1;
        while start > 0 && left.remove(&list[start - 1]) {
            start -= 1;
        }
        while end < list.len() && left.remove(&list[end]) {
            end += 1;
        }
        list.drain(start..end);
    }
}

/// Puts boxes into a list after one of its own, or at its start.
pub(crate) fn put_after(list: &mut Vec<Id>, after: Option<Id>, items: &[Id]) {
    let at = after.map_or(0, |after| position(list, after) + 1);
    list.splice(at..at, items.iter().copied());
}

pub(crate) fn position(list: &[Id], id: Id) -> usize {
    list.iter()
        .position(|&item| item == id)
        .expect("a box in its list")
}
