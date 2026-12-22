// SPDX-License-Identifier: MIT
//! AccessKit hides the document's children that are out of view, apart from
//! those next to one in view. Its adapters look at that again only for a
//! node whose data changed, and AT-SPI serves only the nodes it saw come into
//! view. A scroll changes the data of the scroll container alone, so the
//! nodes it brings in or out of view get a change of their own: the last bit
//! of their right edge.
use std::collections::{HashMap, HashSet};

use vellium_types::{
    Size,
    a11y::{A11yPatch, AccessibleDocument, accesskit as ax},
};

use super::place::Places;

/// Edges this close to touching can count as overlapping or not, once they
/// are scaled to device pixels.
const TOUCHING: f64 = 1e-3;

#[derive(Default)]
pub(crate) struct View {
    /// The nodes AccessKit may hide, in reading order.
    shown: Vec<Shown>,
    index: HashMap<ax::NodeId, usize>,
    nudged: HashSet<ax::NodeId>,
    /// From the document to the window, where AccessKit looks at bounding
    /// boxes.
    plane: ax::Affine,
}

struct Shown {
    id: ax::NodeId,
    space: usize,
    bounds: ax::Rect,
    /// How far it or a node next to it reaches into the view.
    reach: f64,
}

fn overlap(bounds: ax::Rect, view: ax::Rect) -> f64 {
    if bounds.is_empty() {
        return f64::NEG_INFINITY;
    }
    let x = bounds.x1.min(view.x1) - bounds.x0.max(view.x0);
    let y = bounds.y1.min(view.y1) - bounds.y0.max(view.y0);
    x.min(y)
}

fn differs(old: f64, new: f64) -> bool {
    let same = old > TOUCHING && new > TOUCHING || old < -TOUCHING && new < -TOUCHING;
    !(same || old == new || old.is_nan())
}

impl View {
    /// Follows a new projection and marks the nodes whose exposure can have
    /// changed since the last.
    pub fn project(
        &mut self,
        tree: &mut AccessibleDocument,
        plane: ax::Affine,
        places: &Places<'_>,
        space_of: impl Fn(ax::NodeId) -> Option<usize>,
    ) {
        self.plane = plane;
        let index: HashMap<_, _> = tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
        let mut shown = Vec::new();
        let children = |id, space| {
            let node: &ax::Node = index[&id];
            node.children()
                .iter()
                .rev()
                .map(move |&child| (child, space))
        };
        let mut pending: Vec<_> = children(tree.root, 0).collect();
        while let Some((id, outer)) = pending.pop() {
            let space = space_of(id).unwrap_or(outer);
            let node = index[&id];
            if matches!(node.role(), ax::Role::GenericContainer | ax::Role::TextRun) {
                pending.extend(children(id, space));
            } else if let Some(bounds) = node.bounds() {
                shown.push(Shown {
                    id,
                    space,
                    bounds,
                    reach: f64::NEG_INFINITY,
                });
            }
        }
        let old: HashMap<_, _> = self.shown.iter().map(|old| (old.id, old.reach)).collect();
        for shown in &mut shown {
            // One that is new to the client has nothing to compare.
            shown.reach = old.get(&shown.id).copied().unwrap_or(f64::NAN);
        }
        self.index = shown
            .iter()
            .enumerate()
            .map(|(index, shown)| (shown.id, index))
            .collect();
        self.shown = shown;
        self.look(places);
        self.nudged.retain(|id| index.contains_key(id));
        for (id, node) in &mut tree.nodes {
            if let Some(bounds) = node.bounds().filter(|_| self.nudged.contains(id)) {
                node.set_bounds(self.settle(*id, bounds));
            }
        }
    }

    /// [`Self::project`] for a patch, which it adds nodes to.
    pub fn follow(&mut self, patch: &mut A11yPatch, places: &Places<'_>) {
        let nodes = patch
            .nodes
            .iter()
            .filter_map(|(id, node)| Some((*id, node.bounds()?)));
        for (id, bounds) in nodes.chain(patch.bounds.iter().copied()) {
            if let Some(&index) = self.index.get(&id) {
                self.shown[index].bounds = bounds;
            }
        }
        let mut nudged = self.look(places);
        for (id, node) in &mut patch.nodes {
            if let Some(bounds) = node.bounds() {
                node.set_bounds(self.settle(*id, bounds));
            }
            nudged.remove(id);
        }
        for (id, bounds) in &mut patch.bounds {
            *bounds = self.settle(*id, *bounds);
            nudged.remove(id);
        }
        patch.bounds.extend(nudged.into_iter().map(|id| {
            let bounds = self.shown[self.index[&id]].bounds;
            (id, self.settle(id, bounds))
        }));
    }

    /// Changes the nodes that AccessKit may show or hide now, and returns
    /// them.
    fn look(&mut self, places: &Places<'_>) -> HashSet<ax::NodeId> {
        let plane = self.plane;
        let Size { width, height } = places.geometry.viewport().border_box.size;
        let view = plane.transform_rect_bbox(ax::Rect::new(0.0, 0.0, width.into(), height.into()));
        let depth = |shown: &Shown| {
            let bounds = shown.bounds - places.shift(shown.space);
            overlap(plane.transform_rect_bbox(bounds), view)
        };
        let mut nudged = HashSet::new();
        let mut before = f64::NEG_INFINITY;
        let mut own = self.shown.first().map_or(before, depth);
        for index in 0..self.shown.len() {
            let after = self.shown.get(index + 1).map_or(f64::NEG_INFINITY, depth);
            let shown = &mut self.shown[index];
            let reach = own.max(before).max(after);
            if differs(std::mem::replace(&mut shown.reach, reach), reach) {
                nudged.insert(shown.id);
                if !self.nudged.remove(&shown.id) {
                    self.nudged.insert(shown.id);
                }
            }
            (before, own) = (own, after);
        }
        nudged
    }

    fn settle(&self, id: ax::NodeId, mut bounds: ax::Rect) -> ax::Rect {
        if self.nudged.contains(&id) {
            bounds.x1 = bounds.x1.next_up();
        }
        bounds
    }
}
