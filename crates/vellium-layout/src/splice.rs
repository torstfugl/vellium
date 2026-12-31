// SPDX-License-Identifier: MIT
//! Finds the changes to a child list that can go into the box of the parent,
//! or into its segments if that is a long stack, without building that box and
//! going through all of the children again.

use style::{
    computed_values::white_space_collapse::T as Collapse, selector_parser::PseudoElement,
    values::specified::box_::DisplayOutside,
};
use taffy::Display;
use vellium_mirror::{ChildChanges, Document};
use vellium_types::{NodeId, fragment::FragmentKind};

use crate::{
    Id,
    boxes::{Principals, counts_items},
    inline,
    tree::{Boxes, Content},
};
use rustc_hash::FxHashSet;

/// Past this many separate places, building the stack again does less.
const MAX_PLACES: usize = 64;

/// The same for boxes taken out of a list without segments.
const MAX_LISTED: usize = 256;

/// Why a change to a child list builds the parent's box again.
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

/// Boxes to take out of a box, and elements to build boxes for.
#[derive(Debug)]
pub(crate) struct Splice {
    /// The long stack or other block container.
    pub parent: Id,
    pub removed: Vec<Id>,
    /// Elements in a row, and the kept box they come after, if any.
    pub inserted: Vec<(Option<Id>, Vec<NodeId>)>,
    /// The siblings read to find the boxes before the new ones.
    pub passed: usize,
}

/// Whether an item, or one on a line of text among the items, has a marker that
/// counts the items before it.
pub(crate) fn holds_number(boxes: &Boxes, item: Id) -> bool {
    let counts = |id: Id| boxes[id].css.as_ref().is_some_and(counts_items);
    match boxes[item].content {
        Content::Inline(_) => boxes[item].children.iter().any(|&id| counts(id)),
        _ => counts(item),
    }
}

/// Whether a box without segments holds the boxes of its children in a list
/// that others can go into. One in a table or right in the viewport is laid
/// out by more than its own style.
pub(crate) fn lists_blocks(document: &Document, boxes: &Boxes, id: Id) -> bool {
    let node = &boxes[id];
    node.stack.is_none()
        && node.kind == FragmentKind::Box
        && !node.anonymous
        && !node.children.is_empty()
        && matches!(node.style.display, Display::Block | Display::FlowRoot)
        && node.parent.is_some_and(|parent| {
            !boxes[parent].content.holds_cells() && boxes[parent].kind != FragmentKind::Viewport
        })
        && document.html_element(node.owner) != Some("legend")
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
        // The first letter can go to another line of text.
        || document
            .pseudo_style(parent, PseudoElement::FirstLetter)
            .is_some()
    {
        return Err(SpliceFallback::ParentKind);
    }
    // A box between such floats would leave the line on the wrong side of it.
    if node.floats_pass_line {
        return Err(SpliceFallback::Neighbor);
    }
    let numbered = match &node.stack {
        Some(stack) => stack.numbered,
        None => node
            .children
            .iter()
            .any(|&child| holds_number(boxes, child)),
    };
    if numbered {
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
        !document.is_displayed(node)
    };
    let makes_item = |node: NodeId| {
        document.html_element(node) != Some("br")
            && document.computed_style(node).is_some_and(|css| {
                css.get_display().outside() == DisplayOutside::Block
                    && !css.get_box().position.is_absolutely_positioned()
            })
    };

    let was_hidden = |node| changes.hidden.contains(node) && !principals.contains_key(node);
    let is_hidden = |node: &NodeId| !document.is_text(*node) && !document.is_displayed(*node);
    // A hidden element parts the table cells and rows around it. Otherwise it
    // changes nothing, wherever it is.
    if (changes.removed.iter().any(was_hidden) || changes.inserted.iter().any(is_hidden))
        && node.children.iter().any(|&child| {
            let child = &boxes[child];
            let inline = matches!(child.content, Content::Inline(_));
            child.anonymous || inline && child.children.iter().any(|&id| boxes[id].anonymous)
        })
    {
        return Err(SpliceFallback::Neighbor);
    }
    let removed: Vec<_> = changes
        .removed
        .iter()
        .filter(|&node| !was_hidden(node))
        .map(|&node| item(node))
        .collect::<Option<_>>()
        .ok_or(SpliceFallback::ChildKind)?;
    if node.stack.is_none() {
        // Each of them is looked up in the one list, which cannot get empty,
        // as an empty box can have a line of its own.
        if removed.len() > MAX_LISTED {
            return Err(SpliceFallback::ManyPlaces);
        }
        if removed.len() == node.children.len() {
            return Err(SpliceFallback::ParentKind);
        }
    }
    let gone: FxHashSet<_> = removed.iter().copied().collect();
    // One that was hidden is still among the children.
    let kept = |node| item(node).filter(|id| !gone.contains(id));
    let mut places = 0;
    for &id in &removed {
        let [before, after] = [false, true].map(|forward| boxes.beside(id, forward));
        if !stands_alone(before) || !stands_alone(after) {
            return Err(SpliceFallback::Neighbor);
        }
        places += usize::from(before.is_none_or(|before| !gone.contains(&before)));
    }
    let mut inserted = Vec::new();
    let mut seen = FxHashSet::default();
    let new: FxHashSet<_> = {
        let inserted = changes.inserted.iter().copied();
        inserted.filter(|node| !is_hidden(node)).collect()
    };
    let children = document.children(parent).unwrap_or_default();
    // Most children are hidden, as in a list that shows only what is on screen.
    // Going from a new one to the box before it would read the style of each
    // hidden one between them.
    let sparse = 2 * node.children.len() < children.len()
        && node.children.iter().all(|child| {
            stands_alone(Some(*child))
                && (gone.contains(child) || document.parent(boxes[*child].owner) == Some(parent))
        });
    if sparse {
        let shown: FxHashSet<_> = node
            .children
            .iter()
            .filter(|id| !gone.contains(id))
            .map(|&id| boxes[id].owner)
            .collect();
        let mut after = None;
        let mut elements = Vec::new();
        // Tells most of the others apart without looking them up.
        let slots = || new.iter().chain(&shown).map(|node| node.slot());
        let first = slots().min().unwrap_or_default();
        let last = slots().max().unwrap_or_default();
        let near = |child: &&NodeId| (first..=last).contains(&child.slot());
        for &child in children.iter().filter(near) {
            if new.contains(&child) {
                if makes_item(child) {
                    if document
                        .computed_style(child)
                        .is_some_and(|css| counts_items(&css))
                    {
                        return Err(SpliceFallback::Numbered);
                    }
                    elements.push(child);
                } else if !has_no_box(child) {
                    return Err(SpliceFallback::ChildKind);
                }
            } else if shown.contains(&child) {
                if !elements.is_empty() {
                    inserted.push((after, std::mem::take(&mut elements)));
                }
                after = kept(child);
            }
        }
        if !elements.is_empty() {
            inserted.push((after, elements));
        }
        if places + inserted.len() > MAX_PLACES {
            return Err(SpliceFallback::ManyPlaces);
        }
        return Ok(Splice {
            parent: stack,
            removed,
            inserted,
            passed: 0,
        });
    }
    // Going past all children, hidden ones too, is what a new box would do.
    let mut steps = children.len();
    for &node in &new {
        if seen.contains(&node) {
            continue;
        }
        let mut first = node;
        let mut after = None;
        while let Some(before) = document.previous_sibling(first) {
            steps = steps.checked_sub(1).ok_or(SpliceFallback::ManyPlaces)?;
            if !new.contains(&before) {
                after = kept(before);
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
            if new.contains(&node) {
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
            } else if seen.len() == new.len() || kept(node).is_some() {
                // The box that follows is looked at below.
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
        parent: stack,
        removed,
        inserted,
        passed: children.len() - steps,
    })
}

/// Takes boxes out of a list. Neighbours go together, so that a long run of
/// them is one search and one move.
pub(crate) fn take_out(list: &mut Vec<Id>, removed: &[Id]) {
    let mut left: FxHashSet<_> = removed.iter().copied().collect();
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
