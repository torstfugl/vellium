// SPDX-License-Identifier: MIT
//! AccessKit hides the document's children that are out of view, apart from
//! those next to one in view. Its adapters look at that again only for a
//! node whose data changed, and AT-SPI serves only the nodes it saw come into
//! view. A scroll changes the data of the scroll container alone, so the
//! nodes it brings in or out of view get a change of their own: the last bit
//! of their right edge, and of the left one too where they have no width.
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
    /// The nodes AccessKit may hide, in no order, and the places left free.
    shown: Vec<Shown>,
    free: Vec<usize>,
    index: HashMap<ax::NodeId, usize>,
    /// Their places in reading order.
    order: Vec<usize>,
    /// The document's node and the containers in it that AccessKit leaves
    /// out, whose children take their place.
    open: HashMap<ax::NodeId, Open>,
    nudged: HashSet<ax::NodeId>,
    /// The last ID given to a node so far. They only go up, so a node with a
    /// later one is new to the client.
    newest: u64,
    /// From the document to the window, where AccessKit looks at bounding
    /// boxes.
    plane: ax::Affine,
}

struct Open {
    parent: Option<ax::NodeId>,
    space: usize,
    children: Vec<ax::NodeId>,
}

/// What was taken out of the reading order, by node.
#[derive(Default)]
struct Loose {
    shown: HashMap<ax::NodeId, Shown>,
    open: HashMap<ax::NodeId, Open>,
}

#[derive(Clone, Copy)]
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
        let old = self.index.iter();
        let loose = Loose {
            shown: old.map(|(id, &slot)| (*id, self.shown[slot])).collect(),
            open: HashMap::new(),
        };
        self.shown.clear();
        self.free.clear();
        self.index.clear();
        self.order.clear();
        let root = Open {
            parent: None,
            space: 0,
            children: Vec::new(),
        };
        self.open = HashMap::from([(tree.root, root)]);
        let turned = self.arrange(&index, loose, space_of);
        self.nudge(turned);
        self.look(places);
        self.nudged.retain(|id| index.contains_key(id));
        for (id, node) in &mut tree.nodes {
            if let Some(bounds) = node.bounds().filter(|_| self.nudged.contains(id)) {
                node.set_bounds(self.settle(*id, bounds));
            }
        }
    }

    /// Puts new versions of nodes in the reading order, with what they hold.
    /// Returns those that the client knows and that came into the order or
    /// left it, as a role above them or their place decides whether AccessKit
    /// may hide them.
    fn arrange(
        &mut self,
        new: &HashMap<ax::NodeId, &ax::Node>,
        mut loose: Loose,
        space_of: impl Fn(ax::NodeId) -> Option<usize>,
    ) -> Vec<ax::NodeId> {
        let mut edits = Vec::new();
        for (&id, node) in new {
            let Some(open) = self.open.get(&id) else {
                continue;
            };
            let (old, new_children) = (&open.children, node.children());
            let same = |(a, b): &(&ax::NodeId, &ax::NodeId)| {
                a == b
                    && new.get(a).is_none_or(|node| {
                        (node.role() == ax::Role::GenericContainer) == self.open.contains_key(a)
                            && space_of(**a).is_none_or(|space| self.space(a) == Some(space))
                    })
            };
            let start = old.iter().zip(new_children).take_while(same).count();
            let rest = old[start..].iter().rev();
            let end = rest.zip(new_children[start..].iter().rev());
            let end = end.take_while(same).count();
            edits.push((id, start, old[start..old.len() - end].to_vec(), end));
        }
        // All that moves is taken out before any of it is put back.
        let mut taken = HashSet::new();
        for (_, _, old, _) in &mut edits {
            let mut pending = std::mem::take(old);
            while let Some(id) = pending.pop() {
                if let Some(slot) = self.index.remove(&id) {
                    loose.shown.insert(id, self.shown[slot]);
                    taken.insert(slot);
                } else if let Some(open) = self.open.remove(&id) {
                    pending.extend(&open.children);
                    loose.open.insert(id, open);
                }
            }
        }
        if !taken.is_empty() {
            self.order.retain(|slot| !taken.contains(slot));
            self.free.extend(taken);
        }
        // A container that was taken out comes back with the one it is in.
        edits.retain(|(id, ..)| self.open.contains_key(id));
        for &(id, ..) in &edits {
            let open = self.open.get_mut(&id).expect("a container that stays");
            open.children = new[&id].children().to_vec();
        }
        let mut turned = Vec::new();
        for (id, start, _, end) in edits {
            let children = &self.open[&id].children;
            let end = children.len() - end;
            let put = children[start..end].to_vec();
            let slots = self.put(id, put, new, &mut loose, &mut turned, &space_of);
            if !slots.is_empty() {
                let next = self.shown_after(id, end);
                let at = next.and_then(|next| self.order.iter().position(|&slot| slot == next));
                let at = at.unwrap_or(self.order.len());
                self.order.splice(at..at, slots);
            }
        }
        turned.extend(loose.shown.into_keys().filter(|id| new.contains_key(id)));
        self.newest = new.keys().map(|id| id.0).fold(self.newest, u64::max);
        turned
    }

    /// The space of a node in the reading order or a container in it. A
    /// scroll container that was built again has another one.
    fn space(&self, id: &ax::NodeId) -> Option<usize> {
        let shown = self.index.get(id).map(|&slot| self.shown[slot].space);
        shown.or_else(|| self.open.get(id).map(|open| open.space))
    }

    /// Makes places for nodes in a container, and returns them in order.
    fn put(
        &mut self,
        parent: ax::NodeId,
        nodes: Vec<ax::NodeId>,
        new: &HashMap<ax::NodeId, &ax::Node>,
        loose: &mut Loose,
        turned: &mut Vec<ax::NodeId>,
        space_of: impl Fn(ax::NodeId) -> Option<usize>,
    ) -> Vec<usize> {
        let mut slots = Vec::new();
        let space = self.open[&parent].space;
        let mut pending: Vec<_> = nodes
            .into_iter()
            .rev()
            .map(|id| (id, parent, space))
            .collect();
        while let Some((id, parent, outer)) = pending.pop() {
            let old = loose.shown.remove(&id);
            let shown = match new.get(&id) {
                Some(node) if node.role() == ax::Role::GenericContainer => None,
                Some(node) if node.role() == ax::Role::TextRun => continue,
                Some(node) => {
                    let Some(bounds) = node.bounds() else {
                        continue;
                    };
                    if old.is_none() && id.0 <= self.newest {
                        turned.push(id);
                    }
                    Some(Shown {
                        id,
                        space: space_of(id).unwrap_or(outer),
                        bounds,
                        // One that was not here has nothing to compare.
                        reach: old.map_or(f64::NAN, |old| old.reach),
                    })
                }
                None => old,
            };
            if let Some(shown) = shown {
                let slot = self.free.pop().unwrap_or(self.shown.len());
                if slot == self.shown.len() {
                    self.shown.push(shown);
                } else {
                    self.shown[slot] = shown;
                }
                self.index.insert(id, slot);
                slots.push(slot);
                continue;
            }
            let open = match new.get(&id) {
                Some(node) => Open {
                    parent: Some(parent),
                    space: space_of(id).unwrap_or(outer),
                    children: node.children().to_vec(),
                },
                None => match loose.open.remove(&id) {
                    Some(open) => Open {
                        parent: Some(parent),
                        ..open
                    },
                    None => continue,
                },
            };
            let children = open.children.iter().rev();
            pending.extend(children.map(|&child| (child, id, open.space)));
            self.open.insert(id, open);
        }
        slots
    }

    /// The first node in reading order from a child of a container on.
    fn shown_after(&self, container: ax::NodeId, child: usize) -> Option<usize> {
        let (mut container, mut from) = (container, child);
        loop {
            let open = &self.open[&container];
            let mut pending: Vec<_> = vec![open.children[from..].iter()];
            while let Some(children) = pending.last_mut() {
                let Some(child) = children.next() else {
                    pending.pop();
                    continue;
                };
                if let Some(&slot) = self.index.get(child) {
                    return Some(slot);
                }
                if let Some(open) = self.open.get(child) {
                    pending.push(open.children.iter());
                }
            }
            let parent = open.parent?;
            let siblings = &self.open[&parent].children;
            from = 1 + siblings.iter().position(|&id| id == container)?;
            container = parent;
        }
    }

    /// Follows nodes that came, went or have other children.
    pub fn restructure(
        &mut self,
        patch: &A11yPatch,
        space_of: impl Fn(ax::NodeId) -> Option<usize>,
    ) {
        let new = patch.nodes.iter().map(|(id, node)| (*id, node)).collect();
        let turned = self.arrange(&new, Loose::default(), space_of);
        self.nudge(turned);
        for id in &patch.retired {
            self.nudged.remove(id);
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
        let mut spaces = places.clients();
        spaces.iter_mut().for_each(|space| *space = plane * *space);
        let depth =
            |shown: &Shown| overlap(spaces[shown.space].transform_rect_bbox(shown.bounds), view);
        let mut nudged = HashSet::new();
        let mut before = f64::NEG_INFINITY;
        let place = |index: usize| self.order.get(index).map(|&slot| &self.shown[slot]);
        let mut own = place(0).map_or(before, depth);
        for index in 0..self.order.len() {
            let after = self.order.get(index + 1);
            let after = after.map_or(f64::NEG_INFINITY, |&slot| depth(&self.shown[slot]));
            let shown = &mut self.shown[self.order[index]];
            let reach = own.max(before).max(after);
            if differs(std::mem::replace(&mut shown.reach, reach), reach) {
                nudged.insert(shown.id);
            }
            (before, own) = (own, after);
        }
        self.nudge(nudged.iter().copied());
        nudged
    }

    /// Gives nodes the other one of their two right edges.
    fn nudge(&mut self, ids: impl IntoIterator<Item = ax::NodeId>) {
        for id in ids {
            if !self.nudged.remove(&id) {
                self.nudged.insert(id);
            }
        }
    }

    fn settle(&self, id: ax::NodeId, mut bounds: ax::Rect) -> ax::Rect {
        if self.nudged.contains(&id) {
            // Wider, a node that ends where the view starts would come into it.
            // One without a width stays that way, or AccessKit would show it.
            if bounds.x0 == bounds.x1 {
                bounds.x0 = bounds.x0.next_down();
            }
            bounds.x1 = bounds.x1.next_down();
        }
        bounds
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree of containers and other nodes, by child lists.
    struct Model {
        random: u64,
        /// The nodes that are the other kind than their number says.
        turned: HashSet<usize>,
        children: Vec<Vec<usize>>,
    }

    impl Model {
        fn below(&mut self, limit: usize) -> usize {
            self.random = self
                .random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.random >> 33) as usize % limit
        }

        fn inside(&self, top: usize) -> Vec<usize> {
            let mut nodes = vec![top];
            let mut next = 0;
            while let Some(&node) = nodes.get(next) {
                nodes.extend(&self.children[node]);
                next += 1;
            }
            nodes
        }

        fn node(&self, id: usize) -> (ax::NodeId, ax::Node) {
            let role = [ax::Role::GenericContainer, ax::Role::Button]
                [usize::from((id % 3 == 1) != self.turned.contains(&id))];
            let mut node = ax::Node::new(role);
            node.set_bounds(ax::Rect::ZERO);
            let children = self.children[id].iter();
            node.set_children(
                children
                    .map(|&id| ax::NodeId(id as u64))
                    .collect::<Vec<_>>(),
            );
            (ax::NodeId(id as u64), node)
        }
    }

    fn order(view: &View) -> Vec<ax::NodeId> {
        view.order.iter().map(|&slot| view.shown[slot].id).collect()
    }

    fn arranged(nodes: &[(ax::NodeId, ax::Node)]) -> View {
        let root = Open {
            parent: None,
            space: 0,
            children: Vec::new(),
        };
        let mut view = View {
            open: HashMap::from([(ax::NodeId(0), root)]),
            ..View::default()
        };
        let new = nodes.iter().map(|(id, node)| (*id, node)).collect();
        view.arrange(&new, Loose::default(), |_| None);
        view
    }

    #[test]
    fn nodes_that_move_keep_the_reading_order() {
        for seed in 1..60 {
            let mut model = Model {
                random: seed,
                turned: HashSet::new(),
                children: vec![Vec::new()],
            };
            let mut view = arranged(&[model.node(0)]);
            for _ in 0..80 {
                let mut changed = HashSet::new();
                let all = model.inside(0);
                let turned = all[model.below(all.len())];
                if turned != 0 {
                    if !model.turned.remove(&turned) {
                        model.turned.insert(turned);
                    }
                    changed.extend(
                        all.iter()
                            .filter(|&&id| model.children[id].contains(&turned)),
                    );
                    changed.extend(model.inside(turned));
                }
                for _ in 0..=model.below(4) {
                    let all = model.inside(0);
                    let mut moved = all[model.below(all.len())];
                    if moved == 0 || model.below(3) == 0 {
                        moved = model.children.len();
                        model.children.push(Vec::new());
                    } else {
                        let parent = all.iter().find(|&&id| model.children[id].contains(&moved));
                        let parent = *parent.unwrap();
                        model.children[parent].retain(|&id| id != moved);
                        changed.insert(parent);
                    }
                    if model.below(4) > 0 {
                        let inside = model.inside(moved);
                        let mut places = model.inside(0);
                        places.retain(|id| !inside.contains(id));
                        let parent = places[model.below(places.len())];
                        let at = model.below(model.children[parent].len() + 1);
                        model.children[parent].insert(at, moved);
                        changed.insert(parent);
                        changed.extend(inside);
                    }
                }
                let all = model.inside(0);
                let nodes = |ids: &mut dyn Iterator<Item = &usize>| {
                    ids.map(|&id| model.node(id)).collect::<Vec<_>>()
                };
                let patch = A11yPatch {
                    nodes: nodes(&mut all.iter().filter(|id| changed.contains(id))),
                    ..A11yPatch::default()
                };
                view.restructure(&patch, |_| None);
                let fresh = arranged(&nodes(&mut all.iter()));
                assert_eq!(order(&view), order(&fresh), "seed {seed}");
                assert_eq!(view.index.len(), view.order.len());
                assert_eq!(view.open.len(), fresh.open.len());
            }
        }
    }
}
