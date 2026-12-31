// SPDX-License-Identifier: MIT

use std::collections::BTreeMap;

use rustc_hash::FxHashSet;

use crate::{
    anchor::{Anchor, Anchoring},
    fragments::Changes,
};
use vellium_mirror::Document;
use vellium_types::{
    NodeId, Point, ScrollOffset,
    engine::ScrollerOffset,
    fragment::{Fragment, FragmentId, FragmentKind, FragmentTree, ScrollFrame},
    scroll::reach,
};

#[derive(Clone, Copy, Debug, Default)]
struct Position {
    offset: Point,
    generation: u64,
    moved: Point,
    /// What the box holds on to since it scrolled last.
    anchor: Option<Anchor>,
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
        let mut gone = Vec::new();
        for fragment in &changes.removed {
            if let Some(scroll) = &fragment.scroll
                && self.fragments.get(&scroll.owner) == Some(&fragment.id)
            {
                self.fragments.remove(&scroll.owner);
                gone.push(scroll.owner);
            }
        }
        for id in changes.made_boxes.iter().map(FragmentId) {
            let Some(fragment) = tree.nodes.get(&id) else {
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
            } else if self.fragments.get(&fragment.owner) == Some(&id) {
                self.fragments.remove(&fragment.owner);
                self.renumber(fragment.owner);
            }
        }
        for owner in gone {
            if !self.fragments.contains_key(&owner) {
                self.renumber(owner);
            }
        }
    }

    /// Whether any box is scrolled or was before it stopped scrolling.
    pub fn remembers(&self) -> bool {
        let mut positions = self.positions.values();
        positions.any(|at| at.offset != Point::default())
    }

    /// Puts back what is in a node that was taken out or moved: it starts over
    /// from the top, as in Chromium, unlike a box that was only hidden.
    pub fn start_over(&mut self, document: &Document, moved: &FxHashSet<NodeId>) {
        for (&owner, at) in &mut self.positions {
            let mut line = std::iter::successors(Some(owner), |&node| document.flat_parent(node));
            if at.offset != Point::default() && line.any(|node| moved.contains(&node)) {
                at.offset = Point::default();
                at.anchor = None;
                at.generation = at.generation.saturating_add(1);
                self.changed = true;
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

    /// How far each box is scrolled that is.
    pub fn scrolled(&self) -> impl Iterator<Item = (NodeId, Point)> + '_ {
        let positions = self.positions.iter();
        positions
            .filter(|(owner, at)| {
                at.offset != Point::default() && self.fragments.contains_key(owner)
            })
            .map(|(&owner, at)| (owner, at.offset))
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
                if position.offset != offset {
                    position.anchor = None;
                }
                position.offset = offset;
                position.generation = generation;
                self.publish(tree, owner);
                applied = true;
            }
        }
        applied
    }

    /// What each scrolled box should hold on to, before a layout.
    pub fn choose_anchors(&self, anchoring: &Anchoring<'_>) -> Vec<Option<Anchor>> {
        let positions = self.positions.iter();
        let chosen = positions.map(|(owner, position)| {
            let scroller = self.fragments.get(owner);
            let scroller = scroller.and_then(|id| anchoring.geometry.tree.nodes.get(id));
            scroller.and_then(|scroller| anchoring.choose(scroller, position.anchor))
        });
        chosen.collect()
    }

    /// Has the scrolled boxes hold on to what was chosen for each.
    pub fn hold(&mut self, anchors: Vec<Option<Anchor>>) {
        for (position, anchor) in self.positions.values_mut().zip(anchors) {
            position.anchor = anchor;
        }
    }

    /// What the scrolled boxes hold on to.
    pub fn held(&self) -> impl Iterator<Item = NodeId> + '_ {
        let anchors = self.positions.values().filter_map(|at| at.anchor);
        anchors.map(|anchor| anchor.owner())
    }

    /// The elements whose boxes were scrolled, whatever they do now.
    pub fn owners(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.positions.keys().copied()
    }

    /// The boxes that hold on to something, inner ones first. The anchor of an
    /// outer box can be in one of them, which may put it back in place.
    pub fn anchored(&self, document: &Document) -> Vec<NodeId> {
        let depth = |&node: &NodeId| {
            std::iter::successors(Some(node), |&node| document.flat_parent(node)).count()
        };
        let held = self.positions.iter().filter(|(_, at)| at.anchor.is_some());
        let mut owners: Vec<_> = held.map(|(&owner, _)| owner).collect();
        if owners.len() > 1 {
            owners.sort_by_cached_key(|owner| std::cmp::Reverse(depth(owner)));
        }
        owners
    }

    /// How far a box has to scroll to keep its anchor in place.
    pub fn follow_anchor(&mut self, anchoring: &Anchoring<'_>, owner: NodeId) -> Option<f32> {
        let position = self.positions.get_mut(&owner)?;
        let anchor = position.anchor?;
        let scroller = self.fragments.get(&owner);
        let scroller = scroller.and_then(|id| anchoring.geometry.tree.nodes.get(id));
        match scroller.and_then(|scroller| anchoring.moved(scroller, anchor)) {
            Some(0.0) => None,
            Some(by) if !anchoring.is_held(anchor, owner) => Some(by),
            _ => {
                position.anchor = None;
                None
            }
        }
    }

    /// Scrolls a box down along with its anchor, which it keeps.
    pub fn scroll_along(&mut self, tree: &mut FragmentTree, owner: NodeId, by: f32) {
        let anchor = self.positions.get(&owner).and_then(|at| at.anchor);
        let Some(mut offset) = self.positions.get(&owner).map(|at| at.offset) else {
            return;
        };
        offset.y += by;
        self.scroll_to(tree, owner, offset);
        if let Some(position) = self.positions.get_mut(&owner) {
            position.anchor = anchor;
            self.changed = true;
        }
    }

    /// Gives the boxes of a new layout the offsets from before it, also where
    /// they are too large for it.
    pub fn carry_offsets(&self, tree: &mut FragmentTree) {
        for (owner, position) in &self.positions {
            if position.offset != Point::default()
                && let Some(id) = self.fragments.get(owner)
                && let Some(frame) = tree.nodes.get(id).and_then(|f| f.scroll.as_deref())
                && frame.offset != position.offset
                && let Some(frame) = frame_mut(tree, &self.fragments, *owner)
            {
                frame.offset = position.offset;
            }
        }
    }

    /// A changed scrollport can constrain an existing offset. The clamp is
    /// a document edit and must also reach a compositor holding old bounds.
    pub fn restore_offsets(&mut self, tree: &mut FragmentTree) {
        for &owner in self.fragments.keys() {
            publish(tree, &self.fragments, &mut self.positions, owner);
        }
    }

    /// Scrolls a box to where script asks for, which is at a device pixel as in Chromium.
    pub fn scroll_to_pixel(&mut self, tree: &mut FragmentTree, owner: NodeId, request: Point) {
        if let Some(frame) = frame_mut(tree, &self.fragments, owner) {
            let offset = snap(frame, clamp(frame, request));
            self.scroll_to(tree, owner, offset);
        }
    }

    pub fn scroll_to(&mut self, tree: &mut FragmentTree, owner: NodeId, request: Point) {
        let Some(frame) = frame_mut(tree, &self.fragments, owner) else {
            return;
        };
        let offset = clamp(frame, request);
        let position = self.positions.entry(owner).or_default();
        if position.offset != offset {
            position.anchor = None;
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
    let mut offset = clamp(frame, position.offset);
    if position.offset != offset {
        offset = snap(frame, offset);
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

/// Rounds an offset to the pixels that the scroller stops at.
fn snap(frame: &ScrollFrame, point: Point) -> Point {
    let axis = |value: f32, pixel: f32| {
        if pixel > 0.0 {
            (value / pixel + 0.5).floor() * pixel
        } else {
            value
        }
    };
    clamp(
        frame,
        Point {
            x: axis(point.x, frame.pixel[0]),
            y: axis(point.y, frame.pixel[1]),
        },
    )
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
    let content = frame.reachable();
    Point {
        x: axis(
            point.x,
            reach(content.origin.x, view.origin.x),
            reach(content.max_x(), view.max_x()),
            frame.scroll_x,
        ),
        y: axis(
            point.y,
            reach(content.origin.y, view.origin.y),
            reach(content.max_y(), view.max_y()),
            frame.scroll_y,
        ),
    }
}
