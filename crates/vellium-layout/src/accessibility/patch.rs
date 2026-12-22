// SPDX-License-Identifier: MIT
//! Follows an edit or a scroll in the last projection. The changed fragments
//! and paragraphs lead to the nodes they place, and the rest is left alone.
//! A change this cannot follow asks for a new projection.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

use parley::Layout;
use vellium_text::TextBrush;
use vellium_types::{
    DocumentId, NodeId, Point, Rect,
    a11y::{A11yNode, A11yNodeIds, A11yPatch, AccessibleDocument, accesskit as ax, set_name},
    engine::EngineError,
    fragment::{Fragment, FragmentId, FragmentKind, FragmentTree, FragmentsSeen, PositionKind},
};

use super::{
    Attached, Exposed, Placement, attach,
    place::{Places, bends, scrolls},
    view::View,
};
use crate::{LayoutEngine, inline::Source, query::Geometry, text_flow::FlowId};

/// A run of a paragraph's text, placed from the paragraph's origin.
pub(crate) struct PlacedRun {
    pub id: ax::NodeId,
    pub owner: NodeId,
    pub rect: Rect,
}

/// The runs a paragraph gave, and what it gave them from.
struct Paragraph {
    layout: Rc<Layout<TextBrush>>,
    sources: Rc<Vec<Source>>,
    runs: Vec<PlacedRun>,
}

/// A node whose bounds follow something other than its own fragment and the
/// scroll container it is in, so every change can move it.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Part {
    Element(NodeId),
    Paragraph(FlowId),
    Generated(FragmentId),
}

/// What about a box decides how the boxes in it are placed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Role {
    bends: bool,
    scrolls: bool,
    position: Option<PositionKind>,
}

impl Role {
    fn of(fragment: &Fragment) -> Self {
        let position = fragment.style.stacking.position;
        Self {
            bends: bends(fragment),
            scrolls: scrolls(fragment).is_some(),
            position: matches!(position, PositionKind::Absolute | PositionKind::Fixed)
                .then_some(position),
        }
    }
}

/// Where the nodes of the last projection came from. The window keeps the
/// nodes themselves.
pub(crate) struct Projection {
    document: DocumentId,
    root: ax::NodeId,
    seen: FragmentsSeen,
    /// The owners of the boxes removed since.
    removed: Vec<NodeId>,
    placement: Placement,
    /// The nodes that are made again from their last version: the scroll
    /// containers and the text fields.
    nodes: HashMap<NodeId, ax::Node>,
    paragraphs: HashMap<FlowId, Paragraph>,
    /// The node of each marker and pseudo-element that has one.
    generated: HashMap<FragmentId, Option<(ax::NodeId, usize)>>,
    /// The boxes with a role, with the parents of those out of the flow.
    roles: HashMap<FragmentId, (Role, Option<FragmentId>)>,
    /// Where the space in each group starts.
    groups: HashMap<FragmentId, Point>,
    /// The rows and row groups, whose bounds are in their table.
    table_parts: BTreeSet<NodeId>,
    unsteady: BTreeSet<Part>,
}

/// The nodes a change can have moved.
#[derive(Default)]
struct Moved {
    elements: Vec<NodeId>,
    paragraphs: Vec<FlowId>,
    generated: Vec<FragmentId>,
}

impl Moved {
    fn note(&mut self, fragment: &Fragment, layout: &LayoutEngine) {
        match fragment.kind {
            kind if is_box(kind) => self.elements.push(fragment.owner),
            FragmentKind::Line => self
                .paragraphs
                .extend(layout.out.flows.of_line(fragment.id)),
            FragmentKind::Marker | FragmentKind::Before | FragmentKind::After => {
                self.generated.push(fragment.id);
            }
            _ => {}
        }
    }

    fn part(&mut self, part: Part) {
        match part {
            Part::Element(owner) => self.elements.push(owner),
            Part::Paragraph(flow) => self.paragraphs.push(flow),
            Part::Generated(id) => self.generated.push(id),
        };
    }
}

fn is_box(kind: FragmentKind) -> bool {
    matches!(
        kind,
        FragmentKind::Viewport
            | FragmentKind::Box
            | FragmentKind::Replaced
            | FragmentKind::EmbeddedDocument
    )
}

fn is_field(node: &ax::Node) -> bool {
    node.text_selection().is_some()
}

impl Projection {
    pub fn new(
        document: DocumentId,
        tree: &AccessibleDocument,
        placement: Placement,
        attached: Attached,
        ids: &A11yNodeIds,
        geometry: &Geometry<'_>,
        layout: &LayoutEngine,
    ) -> Self {
        let mut projection = Self {
            document,
            root: tree.root,
            seen: geometry.tree.nodes.seen(),
            removed: Vec::new(),
            placement,
            nodes: HashMap::new(),
            paragraphs: HashMap::new(),
            generated: HashMap::new(),
            roles: HashMap::new(),
            groups: HashMap::new(),
            table_parts: layout.out.table_parts.keys().copied().collect(),
            unsteady: BTreeSet::new(),
        };
        let mut places = Places::new(geometry, &projection.placement.scrollers);
        for (id, node) in &tree.nodes {
            if let Some(A11yNode::Dom(owner)) = ids.resolve(ax::TreeId::ROOT, *id) {
                let owner = owner.node;
                if projection.placement.scroller(owner).is_some() || is_field(node) {
                    projection.nodes.insert(owner, node.clone());
                }
                if !geometry.document.is_text(owner) {
                    projection.settle_element(&mut places, owner, layout);
                }
            }
        }
        for fragment in geometry.tree.nodes.values() {
            let id = fragment.id;
            match fragment.kind {
                FragmentKind::Group => {
                    let start = FragmentTree::inside(geometry.tree.origin(id), fragment);
                    projection.groups.insert(id, start);
                }
                FragmentKind::Marker | FragmentKind::Before | FragmentKind::After => {
                    projection.generated.insert(id, None);
                }
                _ => {}
            }
            let role = Role::of(fragment);
            if role != Role::default() {
                projection.roles.insert(id, (role, fragment.parent));
            }
        }
        for (id, fragment) in attached.generated {
            let fragment = &geometry.tree.nodes[&fragment];
            let space = projection.placement.nodes[&fragment.owner].space;
            projection.generated.insert(fragment.id, Some((id, space)));
            projection.settle_generated(&mut places, fragment, space);
        }
        projection.keep_paragraphs(attached.runs, &mut places, layout);
        projection
    }

    pub fn note_removed(&mut self, removed: &[Arc<Fragment>]) {
        let boxes = removed.iter().filter(|fragment| is_box(fragment.kind));
        self.removed.extend(boxes.map(|fragment| fragment.owner));
    }

    fn unsteady(&mut self, part: Part, steady: bool) {
        if !steady {
            self.unsteady.insert(part);
        } else if !self.unsteady.is_empty() {
            self.unsteady.remove(&part);
        }
    }

    /// Bounds an element, and notes whether they are steady.
    fn settle_element(
        &mut self,
        places: &mut Places<'_>,
        owner: NodeId,
        layout: &LayoutEngine,
    ) -> ax::Rect {
        let space = self.placement.nodes[&owner].space;
        // A scroll container's node moves with it, but is in the one around.
        let around = self.placement.scroller(owner).map_or(space, |s| s.outer);
        let parts = &layout.out.table_parts;
        let steady =
            owner == places.geometry.document.root() || places.steady_element(around, owner, parts);
        self.unsteady(Part::Element(owner), steady);
        places.element(space, owner, parts)
    }

    fn settle_generated(
        &mut self,
        places: &mut Places<'_>,
        fragment: &Fragment,
        space: usize,
    ) -> ax::Rect {
        let steady = places.steady(space, fragment, false);
        self.unsteady(Part::Generated(fragment.id), steady);
        places.rects(space, &[(fragment, fragment.border_box)])
    }

    fn keep_paragraphs(
        &mut self,
        runs: HashMap<FlowId, Vec<PlacedRun>>,
        places: &mut Places<'_>,
        layout: &LayoutEngine,
    ) {
        for (id, runs) in runs {
            let flow = layout.out.flows.get(id).expect("a paragraph with runs");
            let fragment = &places.geometry.tree.nodes[&flow.fragment];
            let steady = runs
                .iter()
                .all(|run| places.steady(self.placement.nodes[&run.owner].space, fragment, true));
            self.unsteady(Part::Paragraph(id), steady);
            self.paragraphs.insert(
                id,
                Paragraph {
                    layout: Rc::clone(&flow.layout),
                    sources: Rc::clone(&flow.sources),
                    runs,
                },
            );
        }
    }

    /// Finds the nodes that the changed fragments place. `None` if a change
    /// reaches further than that.
    fn moved(&mut self, geometry: &Geometry<'_>, layout: &LayoutEngine) -> Option<Moved> {
        let tree = geometry.tree;
        let changed: HashSet<_> = tree.nodes.changes_since(self.seen)?.iter().collect();
        let mut moved = Moved::default();
        if changed.is_empty() {
            return Some(moved);
        }
        let mut below = Vec::new();
        let mut swept = HashSet::new();
        for &&id in &changed {
            let Some(fragment) = tree.nodes.get(&id) else {
                if self.roles.contains_key(&id) || self.generated.contains_key(&id) {
                    return None;
                }
                self.groups.remove(&id);
                continue;
            };
            let role = Role::of(fragment);
            let (old, parent) = self.roles.get(&id).copied().unwrap_or_default();
            if role != old {
                return None;
            }
            if role.position.is_some() && parent != fragment.parent {
                self.roles.insert(id, (role, fragment.parent));
                below.push(id);
            }
            if fragment.kind == FragmentKind::Group {
                let start = FragmentTree::inside(tree.origin(id), fragment);
                if self.groups.insert(id, start) != Some(start) && swept.insert(id) {
                    below.push(id);
                }
            }
            moved.note(fragment, layout);
        }
        // What is in a group moves with it, and has not changed itself.
        while let Some(id) = below.pop() {
            for &child in &tree.nodes[&id].children {
                let Some(fragment) = tree.nodes.get(&child) else {
                    continue;
                };
                if fragment.kind == FragmentKind::Group {
                    let start = FragmentTree::inside(tree.origin(child), fragment);
                    self.groups.insert(child, start);
                    if !swept.insert(child) {
                        continue;
                    }
                }
                moved.note(fragment, layout);
                below.push(child);
            }
        }
        for &part in &self.unsteady {
            moved.part(part);
        }
        moved.elements.extend(self.removed.iter().copied());
        let parts = &layout.out.table_parts;
        if !parts.is_empty() {
            let owners: HashSet<_> = moved.elements.iter().copied().collect();
            let of_moved = parts
                .iter()
                .filter(|(_, (table, _))| owners.contains(&tree.nodes[table].owner));
            moved.elements.extend(of_moved.map(|(&owner, _)| owner));
        }
        let gone = |owner: &&NodeId| !parts.contains_key(owner);
        moved.elements.extend(self.table_parts.iter().filter(gone));
        moved.elements.sort_unstable();
        moved.elements.dedup();
        if !moved
            .generated
            .iter()
            .all(|id| self.generated.contains_key(id))
        {
            return None;
        }
        Some(moved)
    }

    /// The nodes to update after an edit of the text or value of `edited`, a
    /// layout or a scroll. `None` asks for a new projection.
    pub fn patch(
        &mut self,
        view: &mut View,
        edited: vellium_a11y::Edited,
        touched: BTreeSet<FlowId>,
        ids: &mut A11yNodeIds,
        geometry: &Geometry<'_>,
        layout: &LayoutEngine,
    ) -> Result<Option<A11yPatch>, EngineError> {
        let document = geometry.document;
        let flows = &layout.out.flows;
        for &id in &edited.nodes {
            let follows = if document.is_text(id) {
                let text = String::from_utf16_lossy(document.text(id).unwrap_or_default());
                self.placement.nodes.contains_key(&id) && !text.trim().is_empty()
            } else {
                self.nodes.get(&id).is_some_and(is_field) && layout.out.editing.contains_key(&id)
            };
            if !follows {
                return Ok(None);
            }
        }
        let Some(mut moved) = self.moved(geometry, layout) else {
            return Ok(None);
        };
        moved.paragraphs.extend(touched);
        moved.paragraphs.sort_unstable();
        moved.paragraphs.dedup();
        let (mut texts, fields): (BTreeSet<_>, BTreeSet<_>) =
            edited.nodes.iter().partition(|&&id| document.is_text(id));
        moved.elements.retain(|owner| !fields.contains(owner));
        moved.elements.extend(fields);

        let places = &mut Places::new(geometry, &self.placement.scrollers);
        let is_text = |id: &NodeId| document.is_text(*id);
        let mut shifted = Vec::new();
        for &id in &moved.paragraphs {
            let old = self.paragraphs.get(&id);
            let new = flows.shown(id, geometry.tree);
            if let (Some(old), Some(new)) = (old, new)
                && Rc::ptr_eq(&old.layout, &new.layout)
                && Rc::ptr_eq(&old.sources, &new.sources)
                && places.plain(new.fragment)
            {
                shifted.push(id);
                continue;
            }
            texts.extend(old.iter().flat_map(|old| &old.runs).map(|run| run.owner));
            texts.extend(new.iter().flat_map(|new| new.texts()).filter(is_text));
        }
        // The runs of a text are numbered through all of its paragraphs, and
        // those of a line are linked through all of its texts.
        let mut remade = BTreeSet::new();
        let mut pending: Vec<_> = texts.iter().copied().collect();
        while let Some(text) = pending.pop() {
            for id in flows.of_text(text) {
                if let Some(flow) = flows.shown(id, geometry.tree)
                    && remade.insert(id)
                {
                    pending.extend(flow.texts().filter(is_text).filter(|&id| texts.insert(id)));
                }
            }
        }
        let mut old_runs = Vec::new();
        for id in moved.paragraphs.iter().chain(&remade) {
            if (remade.contains(id) || flows.shown(*id, geometry.tree).is_none())
                && let Some(old) = self.paragraphs.remove(id)
            {
                self.unsteady.remove(&Part::Paragraph(*id));
                old_runs.extend(old.runs.iter().map(|run| run.id));
            }
        }

        let mut patch = A11yPatch::default();
        for (owner, name, description) in edited.names {
            if let Some(node) = self.nodes.get_mut(&owner) {
                set_name(node, &name, &description);
            }
            if let Some(&Exposed { id, .. }) = self.placement.nodes.get(&owner) {
                patch.names.push((id, name, description));
            }
        }
        let mut tree = AccessibleDocument {
            root: self.root,
            focus: None,
            nodes: Vec::new(),
            live_relevant: BTreeMap::new(),
        };
        for &owner in &moved.elements {
            let Some(&Exposed { id, .. }) = self.placement.nodes.get(&owner) else {
                continue;
            };
            let bounds = self.settle_element(places, owner, layout);
            if let Some(node) = self.nodes.get(&owner) {
                if is_field(node) {
                    old_runs.extend(node.children());
                }
                tree.nodes.push((id, node.clone()));
            } else {
                patch.bounds.push((id, bounds));
            }
        }
        for &text in &texts {
            if let Some(&Exposed { id, .. }) = self.placement.nodes.get(&text) {
                let node = vellium_a11y::text(document, text).expect("a text with a node");
                tree.nodes.push((id, node));
            }
        }
        let attached = attach(
            &mut tree,
            self.document,
            ids,
            &self.placement,
            places,
            layout,
            Some(&remade),
        )?;
        for (id, node) in &tree.nodes {
            let Some(A11yNode::Dom(owner)) = ids.resolve(ax::TreeId::ROOT, *id) else {
                continue;
            };
            if let Some(kept) = self.nodes.get_mut(&owner.node) {
                kept.clone_from(node);
            } else if node.children().is_empty() {
                ids.finish_text_runs(owner, 0);
            }
        }
        self.keep_paragraphs(attached.runs, places, layout);
        patch.nodes = tree.nodes;

        for id in shifted.into_iter().filter(|id| !remade.contains(id)) {
            let flow = flows.get(id).expect("a paragraph that moved");
            let fragment = &geometry.tree.nodes[&flow.fragment];
            let runs = &self.paragraphs[&id].runs;
            for runs in runs.chunk_by(|a, b| a.owner == b.owner) {
                let owner = runs[0].owner;
                let Exposed { id: node, space } = self.placement.nodes[&owner];
                let mut bounds: Option<ax::Rect> = None;
                for run in runs {
                    let rect = places.run(space, fragment, flow.origin, run.rect).bounds;
                    patch.bounds.push((run.id, rect));
                    bounds = Some(bounds.map_or(rect, |b| b.union(rect)));
                }
                let mut others = flows.of_text(owner).filter(|&other| other != id).peekable();
                if others.peek().is_some() {
                    // Another paragraph shows the rest of the text.
                    for other in others {
                        let Some(paragraph) = self.paragraphs.get(&other) else {
                            continue;
                        };
                        let flow = flows.get(other).expect("a paragraph of the text");
                        let fragment = &geometry.tree.nodes[&flow.fragment];
                        for run in paragraph.runs.iter().filter(|run| run.owner == owner) {
                            let rect = places.run(space, fragment, flow.origin, run.rect).outer();
                            bounds = Some(bounds.map_or(rect, |b| b.union(rect)));
                        }
                    }
                }
                patch.bounds.extend(bounds.map(|bounds| (node, bounds)));
            }
        }
        for id in moved.generated {
            if let Some((node, space)) = self.generated[&id] {
                let fragment = &geometry.tree.nodes[&id];
                let bounds = self.settle_generated(places, fragment, space);
                patch.bounds.push((node, bounds));
            }
        }
        old_runs.retain(|id| ids.resolve(ax::TreeId::ROOT, *id).is_none());
        patch.retired = old_runs;
        view.follow(&mut patch, places);
        self.seen = geometry.tree.nodes.seen();
        self.removed.clear();
        self.table_parts = layout.out.table_parts.keys().copied().collect();
        Ok(Some(patch))
    }
}
