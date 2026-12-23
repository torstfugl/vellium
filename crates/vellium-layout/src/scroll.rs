// SPDX-License-Identifier: MIT

use std::collections::BTreeMap;

use crate::fragments::Changes;
use vellium_types::{
    NodeId, Point, ScrollOffset,
    engine::ScrollerOffset,
    fragment::{Fragment, FragmentId, FragmentKind, FragmentTree, ScrollFrame},
};

#[derive(Clone, Copy, Debug, Default)]
struct Position {
    offset: Point,
    generation: u64,
    moved: Point,
}

#[derive(Debug, Default)]
pub(crate) struct ScrollState {
    positions: BTreeMap<NodeId, Position>,
    fragments: BTreeMap<NodeId, FragmentId>,
    changed: bool,
}

fn is_generated(fragment: &Fragment) -> bool {
    matches!(
        fragment.kind,
        FragmentKind::Before | FragmentKind::After | FragmentKind::Marker
    )
}

impl ScrollState {
    pub fn reindex(&mut self, tree: &FragmentTree, changes: &Changes) {
        for fragment in &changes.removed {
            if let Some(scroll) = &fragment.scroll
                && self.fragments.get(&scroll.owner) == Some(&fragment.id)
            {
                self.fragments.remove(&scroll.owner);
            }
        }
        for id in &changes.made {
            let Some(fragment) = tree.nodes.get(id) else {
                continue;
            };
            // A box that only clips is not a scroll container: it stays out of
            // the index, and so out of the offsets the document syncs.
            if let Some(scroll) = &fragment.scroll
                && (scroll.scroll_x || scroll.scroll_y)
            {
                // A box generated for an element can scroll as well, and the
                // offset is the one of the element's own box.
                let own = self.fragments.get(&scroll.owner);
                if is_generated(fragment)
                    && own
                        .and_then(|id| tree.nodes.get(id))
                        .is_some_and(|own| !is_generated(own) && own.scroll.is_some())
                {
                    continue;
                }
                if self.fragments.insert(scroll.owner, fragment.id).is_none() {
                    self.renumber(scroll.owner);
                }
            } else if self.fragments.get(&fragment.owner) == Some(id) {
                self.fragments.remove(&fragment.owner);
                self.renumber(fragment.owner);
            }
        }
    }

    /// A box that starts or stops scrolling reads a different offset, as zero
    /// while it does not scroll, and the newer generation delivers it.
    fn renumber(&mut self, owner: NodeId) {
        if let Some(position) = self.positions.get_mut(&owner) {
            position.generation = position.generation.saturating_add(1);
            self.changed = true;
        }
    }

    pub fn take_changes(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// The offsets of the boxes in the index, and of the boxes that scrolled
    /// before and are not in it.
    pub fn offsets(&self, tree: &FragmentTree) -> Vec<ScrollerOffset> {
        let scrolling = self.fragments.iter().filter_map(|(&owner, id)| {
            let frame = tree.nodes.get(id)?.scroll.as_deref()?;
            Some(ScrollerOffset {
                owner,
                offset: frame.offset,
                generation: frame.generation,
            })
        });
        let stopped = self
            .positions
            .iter()
            .filter(|(owner, _)| !self.fragments.contains_key(owner))
            .map(|(&owner, position)| ScrollerOffset {
                owner,
                offset: Point::default(),
                generation: position.generation,
            });
        scrolling.chain(stopped).collect()
    }

    pub fn forget(&mut self, owner: NodeId) {
        self.positions.remove(&owner);
    }

    /// Publishes compositor offsets newer than the document's, and tells
    /// whether there were any.
    pub fn apply_compositor(&mut self, tree: &mut FragmentTree, offsets: &[ScrollOffset]) -> bool {
        let mut applied = false;
        for scroll in offsets {
            let ScrollOffset {
                owner,
                offset,
                generation,
            } = *scroll;
            let owner = owner.node;
            if self.fragments.contains_key(&owner)
                && offset.x.is_finite()
                && offset.y.is_finite()
                && scroll.is_newer_than(
                    self.positions
                        .get(&owner)
                        .map(|position| position.generation),
                )
            {
                let position = self.positions.entry(owner).or_default();
                position.offset = offset;
                position.generation = generation;
                self.publish(tree, owner);
                applied = true;
            }
        }
        applied
    }

    /// A changed scrollport can constrain an existing offset. The clamp is
    /// a document edit and must also reach a compositor holding old bounds.
    pub fn restore_offsets(&mut self, tree: &mut FragmentTree) {
        for &owner in self.fragments.keys() {
            publish(tree, &self.fragments, &mut self.positions, owner);
        }
    }

    pub fn scroll_to(&mut self, tree: &mut FragmentTree, owner: NodeId, request: Point) {
        let Some(frame) = frame_mut(tree, &self.fragments, owner) else {
            return;
        };
        let offset = clamp(frame, request);
        let position = self.positions.entry(owner).or_default();
        if position.offset != offset {
            position.moved.x += offset.x - position.offset.x;
            position.moved.y += offset.y - position.offset.y;
            position.offset = offset;
            position.generation = position.generation.saturating_add(1);
        }
        frame.offset = position.offset;
        frame.generation = position.generation;
        frame.moved = position.moved;
    }

    pub(crate) fn publish(&mut self, tree: &mut FragmentTree, owner: NodeId) {
        publish(tree, &self.fragments, &mut self.positions, owner);
    }
}

fn publish(
    tree: &mut FragmentTree,
    fragments: &BTreeMap<NodeId, FragmentId>,
    positions: &mut BTreeMap<NodeId, Position>,
    owner: NodeId,
) {
    let Some(position) = positions.get_mut(&owner) else {
        return;
    };
    let Some(frame) = fragments
        .get(&owner)
        .and_then(|id| tree.nodes.get(id)?.scroll.as_deref())
    else {
        return;
    };
    let offset = clamp(frame, position.offset);
    if position.offset != offset {
        position.offset = offset;
        position.generation = position.generation.saturating_add(1);
    }
    let shown = (frame.offset, frame.generation, frame.moved);
    // Whoever reads the tree goes over every fragment that may have changed.
    if shown != (offset, position.generation, position.moved)
        && let Some(frame) = frame_mut(tree, fragments, owner)
    {
        frame.offset = offset;
        frame.generation = position.generation;
        frame.moved = position.moved;
    }
}

fn frame_mut<'a>(
    tree: &'a mut FragmentTree,
    fragments: &BTreeMap<NodeId, FragmentId>,
    owner: NodeId,
) -> Option<&'a mut ScrollFrame> {
    tree.nodes
        .get_mut(fragments.get(&owner)?)?
        .scroll
        .as_deref_mut()
}

pub(crate) fn clamp(frame: &ScrollFrame, point: Point) -> Point {
    let axis = |value: f32, start: f32, end: f32, allowed| {
        if allowed {
            value.clamp(start.min(0.0), end.max(0.0))
        } else {
            0.0
        }
    };
    let view = frame.scrollport;
    let content = frame.content;
    Point {
        x: axis(
            point.x,
            content.origin.x - view.origin.x,
            content.max_x() - view.max_x(),
            frame.scroll_x,
        ),
        y: axis(
            point.y,
            content.origin.y - view.origin.y,
            content.max_y() - view.max_y(),
            frame.scroll_y,
        ),
    }
}
