// SPDX-License-Identifier: MIT
//! Follows an edit or a scroll in the last projection. The changed fragments
//! and paragraphs lead to the nodes they place, and the rest is left alone.
//! A change this cannot follow asks for a new projection.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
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
    Attached, Part as TreePart, Placement, Stages, attach,
    cover::{self, Cover},
    marker_text,
    place::{Places, bends, resizes, scrolls},
    view::View,
};
use crate::{
    LayoutEngine,
    query::{Area, Geometry},
    sources::Sources,
    text_flow::{Displaced, FlowId},
};

/// A run of a paragraph's text, placed from the paragraph's origin.
pub(crate) struct PlacedRun {
    pub id: ax::NodeId,
    pub owner: NodeId,
    pub rect: Rect,
}

/// The runs a paragraph gave, and what it gave them from.
struct Paragraph {
    layout: Arc<Layout<TextBrush>>,
    sources: Arc<Sources>,
    moved: Rc<[Displaced]>,
    runs: Vec<PlacedRun>,
}

/// A node whose bounds follow something other than its own fragment and the
/// mover it is in, so every change can move it.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Part {
    Element(NodeId),
    Paragraph(FlowId),
    Generated(FragmentId),
}

/// A marker or pseudo-element, with its node and text if it has one.
struct Generated {
    fragment: FragmentId,
    node: Option<(ax::NodeId, Box<str>)>,
}

/// What about a box decides how the boxes in it are placed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Role {
    bends: bool,
    resizes: bool,
    scrolls: bool,
    position: Option<PositionKind>,
    /// Whether it is fixed in the viewport, and no box around it contains it.
    in_viewport: bool,
}

impl Role {
    fn of(fragment: &Fragment, tree: &FragmentTree) -> Self {
        let position = fragment.style.stacking.position;
        Self {
            bends: bends(fragment),
            resizes: resizes(fragment),
            scrolls: scrolls(fragment).is_some(),
            position: matches!(position, PositionKind::Absolute | PositionKind::Fixed)
                .then_some(position),
            in_viewport: position == PositionKind::Fixed
                && fragment.containing_block == Some(tree.root),
        }
    }
}

/// Where the nodes of the last projection came from. The window keeps the
/// nodes themselves.
pub(crate) struct Projection {
    document: DocumentId,
    root: ax::NodeId,
    seen: FragmentsSeen,
    /// The fragments removed since, with their owners and whether they were
    /// boxes.
    removed: HashMap<FragmentId, (NodeId, bool)>,
    placement: Placement,
    /// The nodes that are made again from their last version: the movers and
    /// the text fields.
    nodes: HashMap<NodeId, ax::Node>,
    paragraphs: HashMap<FlowId, Paragraph>,
    /// The markers and pseudo-elements by the elements that own them.
    generated: HashMap<NodeId, Vec<Generated>>,
    /// The lists that number their items.
    numbered: HashSet<NodeId>,
    /// The boxes with a role, with the parents of those out of the flow.
    roles: HashMap<FragmentId, (Role, Option<FragmentId>)>,
    /// Where the space in each group starts.
    groups: HashMap<FragmentId, Point>,
    /// The boxes right in a group, with that.
    grouped: HashMap<FragmentId, FragmentId>,
    /// The rows and row groups, whose bounds are in their table.
    table_parts: BTreeSet<NodeId>,
    unsteady: BTreeSet<Part>,
    /// The inline boxes that go on over blocks, which can go.
    over_blocks: HashSet<NodeId>,
    /// What the long ones of those cover.
    covers: HashMap<NodeId, Cover>,
}

/// The nodes a change can have moved.
#[derive(Default)]
struct Moved {
    elements: Vec<NodeId>,
    paragraphs: Vec<FlowId>,
    generated: Vec<FragmentId>,
    /// The owners of the markers and pseudo-elements that came or went, and
    /// the nodes of those that went.
    owners: BTreeSet<NodeId>,
    dropped: Vec<ax::NodeId>,
}

impl Moved {
    fn note(
        &mut self,
        fragment: &Fragment,
        geometry: &Geometry<'_>,
        layout: &LayoutEngine,
        covers: &mut HashMap<NodeId, Cover>,
    ) {
        match fragment.kind {
            kind if is_box(kind) => {
                self.elements.push(fragment.owner);
                if let Some(cover) = covers.get_mut(&fragment.owner) {
                    cover.touch(cover::Part::Slice(fragment.id));
                }
                self.block(fragment, geometry, covers);
            }
            FragmentKind::Line => self
                .paragraphs
                .extend(layout.out.flows.of_line(fragment.id)),
            FragmentKind::Marker | FragmentKind::Before | FragmentKind::After => {
                self.generated.push(fragment.id);
            }
            _ => {}
        }
    }

    /// Notes the inline boxes that go on over a block.
    fn block(
        &mut self,
        block: &Fragment,
        geometry: &Geometry<'_>,
        covers: &mut HashMap<NodeId, Cover>,
    ) {
        for inline in geometry.inline_boxes_around(block) {
            self.elements.push(inline);
            if let Some(cover) = covers.get_mut(&inline) {
                cover.touch(cover::Part::Block(block.owner));
            }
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

/// The group that a fragment is right in.
fn group_around(tree: &FragmentTree, fragment: &Fragment) -> Option<FragmentId> {
    let parent = fragment.parent?;
    (tree.nodes[&parent].kind == FragmentKind::Group).then_some(parent)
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
            removed: HashMap::new(),
            placement,
            nodes: HashMap::new(),
            paragraphs: HashMap::new(),
            generated: HashMap::new(),
            numbered: attached.numbered,
            roles: HashMap::new(),
            groups: HashMap::new(),
            grouped: HashMap::new(),
            table_parts: layout.out.table_parts.keys().copied().collect(),
            unsteady: BTreeSet::new(),
            over_blocks: HashSet::new(),
            covers: HashMap::new(),
        };
        let mut places = projection.placement.places(geometry);
        projection.placement.follow(&places);
        for (id, node) in &tree.nodes {
            if let Some(A11yNode::Dom(owner)) = ids.resolve(ax::TreeId::ROOT, *id) {
                let owner = owner.node;
                if projection.placement.mover(owner).is_some() || is_field(node) {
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
                    let node = None;
                    let generated = projection.generated.entry(fragment.owner).or_default();
                    generated.push(Generated { fragment: id, node });
                }
                _ => {}
            }
            if is_box(fragment.kind)
                && let Some(group) = group_around(geometry.tree, fragment)
            {
                projection.grouped.insert(id, group);
            }
            let role = Role::of(fragment, geometry.tree);
            if role != Role::default() {
                projection.roles.insert(id, (role, fragment.parent));
            }
        }
        projection.keep_generated(attached.generated, &mut places);
        projection.keep_paragraphs(attached.runs, &mut places, layout);
        projection
    }

    pub fn document(&self) -> DocumentId {
        self.document
    }

    /// Whether the fragments still tell all that changed since this was made.
    /// If not, as when a page fills up, [`Self::patch`] has no way to follow.
    pub fn knows_changes(&self, tree: &FragmentTree) -> bool {
        tree.nodes.changes_since(self.seen).is_some()
    }

    pub fn note_removed(&mut self, removed: &[Arc<Fragment>]) {
        let removed = removed.iter();
        self.removed
            .extend(removed.map(|fragment| (fragment.id, (fragment.owner, is_box(fragment.kind)))));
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
        let space = self.placement.nodes[&owner] as usize;
        // A scroll container's node moves with it, but is in the one around.
        let mover = self.placement.mover(owner);
        if let Some(cover) = self.covers.get_mut(&owner) {
            if let Some(bounds) = cover.update(places, space, owner, &layout.out.anonymous) {
                places.known.insert(owner, bounds);
                return bounds;
            }
            self.covers.remove(&owner);
        }
        let around = mover.map_or(space, |mover| mover.outer);
        let areas = places.areas(owner, &layout.out.table_parts);
        let steady = owner == places.geometry.document.root()
            || mover.is_some() && places.resizes(space)
            || places.all_steady(around, &areas);
        if areas.iter().any(|area| area.block.is_some()) {
            self.over_blocks.insert(owner);
            if steady && let Some(cover) = Cover::new(places, &areas) {
                self.covers.insert(owner, cover);
            }
        } else if !self.over_blocks.is_empty() {
            self.over_blocks.remove(&owner);
        }
        self.unsteady(Part::Element(owner), steady);
        places.rects(space, &areas)
    }

    fn settle_generated(
        &mut self,
        places: &mut Places<'_>,
        fragment: &Fragment,
        space: usize,
    ) -> ax::Rect {
        let steady = places.steady(space, fragment, false);
        self.unsteady(Part::Generated(fragment.id), steady);
        places.rects(space, &[Area::own(fragment, fragment.border_box)])
    }

    fn keep_generated(
        &mut self,
        generated: Vec<(ax::NodeId, FragmentId, Box<str>)>,
        places: &mut Places<'_>,
    ) {
        for (id, fragment, text) in generated {
            let fragment = &places.geometry.tree.nodes[&fragment];
            let space = self.placement.nodes[&fragment.owner] as usize;
            self.settle_generated(places, fragment, space);
            let known = self.generated.get_mut(&fragment.owner);
            let known = known
                .into_iter()
                .flatten()
                .find(|g| g.fragment == fragment.id);
            known.expect("a known marker or pseudo-element").node = Some((id, text));
        }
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
            let steady = runs.iter().all(|run| {
                places.steady(self.placement.nodes[&run.owner] as usize, fragment, true)
            });
            self.unsteady(Part::Paragraph(id), steady);
            self.paragraphs.insert(
                id,
                Paragraph {
                    layout: Arc::clone(&flow.layout),
                    sources: Arc::clone(&flow.sources),
                    moved: Rc::clone(&flow.moved),
                    runs,
                },
            );
        }
    }

    /// Finds the nodes that the changed fragments place. `None` if a change
    /// reaches further than that.
    fn moved(
        &mut self,
        geometry: &Geometry<'_>,
        layout: &LayoutEngine,
        rebuilt: &HashSet<NodeId>,
    ) -> Option<Moved> {
        let tree = geometry.tree;
        let changed: HashSet<_> = tree.nodes.changes_since(self.seen)?.iter().collect();
        let mut moved = Moved::default();
        if changed.is_empty() && self.removed.is_empty() && rebuilt.is_empty() {
            return Some(moved);
        }
        // The boxes in another parent, before the groups that moved.
        let mut below = VecDeque::new();
        let mut swept = HashSet::new();
        for &&id in &changed {
            let Some(fragment) = tree.nodes.get(&id) else {
                self.groups.remove(&id);
                self.grouped.remove(&id);
                let (owner, _) = *self.removed.get(&id)?;
                // What is in a box that was not built again keeps its place.
                if self.roles.remove(&id).is_some() && !rebuilt.contains(&owner) {
                    return None;
                }
                if let Some(generated) = self.generated.get_mut(&owner)
                    && let Some(index) = generated.iter().position(|g| g.fragment == id)
                {
                    moved
                        .dropped
                        .extend(generated.remove(index).node.map(|(id, _)| id));
                    if generated.is_empty() {
                        self.generated.remove(&owner);
                    }
                    self.unsteady.remove(&Part::Generated(id));
                    moved.owners.insert(owner);
                }
                continue;
            };
            let owner = fragment.owner;
            let role = Role::of(fragment, geometry.tree);
            let (old, parent) = self.roles.get(&id).copied().unwrap_or_default();
            if role != old {
                if !rebuilt.contains(&owner) {
                    return None;
                }
                self.roles.insert(id, (role, fragment.parent));
            }
            if matches!(
                fragment.kind,
                FragmentKind::Marker | FragmentKind::Before | FragmentKind::After
            ) {
                let generated = self.generated.entry(owner).or_default();
                if generated.iter().all(|g| g.fragment != id) {
                    let node = None;
                    generated.push(Generated { fragment: id, node });
                    moved.owners.insert(owner);
                }
            }
            if role.position.is_some() && parent != fragment.parent {
                self.roles.insert(id, (role, fragment.parent));
                below.push_front((id, true));
            }
            if is_box(fragment.kind) {
                // It can have the same place in another group, or outside of
                // one. What is in it has then moved, but has not changed.
                let group = group_around(tree, fragment);
                let before = match group {
                    Some(group) => self.grouped.insert(id, group),
                    None => self.grouped.remove(&id),
                };
                if before != group {
                    below.push_front((id, true));
                }
            }
            if fragment.kind == FragmentKind::Group {
                let start = FragmentTree::inside(tree.origin(id), fragment);
                if self.groups.insert(id, start) != Some(start) {
                    below.push_back((id, false));
                }
            }
            moved.note(fragment, geometry, layout, &mut self.covers);
        }
        // What is in a group moves with it, and has not changed itself.
        while let Some((id, reparented)) = below.pop_front() {
            for &child in &tree.nodes[&id].children {
                let Some(fragment) = tree.nodes.get(&child) else {
                    continue;
                };
                if fragment.kind == FragmentKind::Group {
                    let start = FragmentTree::inside(tree.origin(child), fragment);
                    let stays = self.groups.insert(child, start) == Some(start);
                    if stays && !reparented {
                        continue;
                    }
                }
                if (reparented || fragment.kind == FragmentKind::Group) && !swept.insert(child) {
                    continue;
                }
                moved.note(fragment, geometry, layout, &mut self.covers);
                below.push_front((child, reparented));
            }
        }
        for &part in &self.unsteady {
            moved.part(part);
        }
        if !rebuilt.is_empty() || !self.removed.is_empty() {
            moved.elements.extend(&self.over_blocks);
        } else {
            // It is as wide as the box around the blocks.
            let is_wider = |inline: &&NodeId| {
                let document = geometry.document;
                let up = |&node: &NodeId| document.flat_parent(node);
                let has_box = |node: &NodeId| {
                    let css = document.computed_style(*node);
                    !geometry.is_inline_box(*node)
                        && css.is_some_and(|css| !css.get_display().is_contents())
                };
                let mut around = std::iter::successors(up(inline), up).filter(has_box);
                let mut boxes = around
                    .next()
                    .into_iter()
                    .flat_map(|node| geometry.boxes(node));
                boxes.any(|fragment| changed.contains(&fragment.id))
            };
            moved
                .elements
                .extend(self.over_blocks.iter().filter(is_wider));
        }
        for (&inline, cover) in &mut self.covers {
            if changed.contains(&cover.around) {
                moved.elements.push(inline);
            }
            for (&id, &(owner, _)) in &self.removed {
                cover.touch_known(cover::Part::Slice(id));
                cover.touch_known(cover::Part::Block(owner));
            }
            for &owner in rebuilt {
                cover.touch_known(cover::Part::Block(owner));
            }
        }
        if !self.covers.is_empty() {
            // One can come into an inline box and stay where it was.
            for block in rebuilt.iter().filter_map(|&id| geometry.boxes(id).next()) {
                moved.block(block, geometry, &mut self.covers);
            }
        }
        let boxes = self.removed.values().filter(|(_, is_box)| *is_box);
        moved.elements.extend(boxes.map(|(owner, _)| *owner));
        let parts = &layout.out.table_parts;
        if !parts.is_empty() {
            let owners: HashSet<_> = moved.elements.iter().copied().collect();
            let mut moves = HashMap::new();
            let of_moved = parts.iter().filter(|(_, (table, _))| {
                *moves
                    .entry(*table)
                    .or_insert_with(|| owners.contains(&tree.nodes[table].owner))
            });
            moved.elements.extend(of_moved.map(|(&owner, _)| owner));
        }
        if !self.table_parts.iter().eq(parts.keys()) {
            let gone = |owner: &&NodeId| !parts.contains_key(owner);
            moved.elements.extend(self.table_parts.iter().filter(gone));
            self.table_parts = parts.keys().copied().collect();
        }
        Some(moved)
    }

    /// Forgets where a node was, before it goes or is placed again.
    fn forget(&mut self, owner: NodeId, old_runs: &mut Vec<ax::NodeId>) {
        if let Some(node) = self.nodes.remove(&owner).filter(is_field) {
            old_runs.extend(node.children());
        }
        self.unsteady.remove(&Part::Element(owner));
        self.covers.remove(&owner);
        self.placement.remove(owner);
    }

    /// The markers with another number, after items came or went before them.
    fn renumber(
        &mut self,
        lists: &[NodeId],
        made: &HashSet<NodeId>,
        places: &mut Places<'_>,
    ) -> Vec<(ax::NodeId, ax::Node)> {
        let Geometry { document, tree, .. } = *places.geometry;
        let mut nodes = Vec::new();
        let mut ordinals = HashMap::new();
        for list in lists {
            if !self.numbered.contains(list) {
                continue;
            }
            for &item in document.children(*list).unwrap_or_default() {
                let generated = self
                    .generated
                    .get_mut(&item)
                    .filter(|_| !made.contains(&item));
                let marker = generated.into_iter().flatten().find_map(|g| {
                    let fragment = &tree.nodes[&g.fragment];
                    let is_marker = fragment.kind == FragmentKind::Marker;
                    is_marker.then_some((fragment, g.node.as_mut()?))
                });
                let Some((fragment, (id, old))) = marker else {
                    continue;
                };
                let text = marker_text(document, item, &mut ordinals).unwrap_or_default();
                if **old == *text {
                    continue;
                }
                *old = text.as_str().into();
                let id = *id;
                let mut node = ax::Node::new(ax::Role::ListMarker);
                node.set_value(text);
                let space = self.placement.nodes[&item] as usize;
                node.set_bounds(self.settle_generated(places, fragment, space));
                nodes.push((id, node));
            }
        }
        nodes
    }

    /// The nodes to update after what `edited` holds, a layout or a scroll.
    /// `None` asks for a new projection.
    #[expect(clippy::too_many_arguments)]
    pub fn patch(
        &mut self,
        view: &mut View,
        semantics: &vellium_a11y::ProjectionCache,
        mut edited: vellium_a11y::Edited,
        touched: BTreeSet<FlowId>,
        ids: &mut A11yNodeIds,
        geometry: &Geometry<'_>,
        layout: &LayoutEngine,
        stages: &mut Stages,
    ) -> Result<Option<A11yPatch>, EngineError> {
        let document = geometry.document;
        let flows = &layout.out.flows;
        for &id in &edited.nodes {
            let follows = if document.is_text(id) {
                let text = String::from_utf16_lossy(document.text(id).unwrap_or_default());
                self.placement.nodes.contains_key(&id) != text.trim().is_empty()
            } else {
                self.nodes.get(&id).is_some_and(is_field) && layout.out.editing.contains_key(&id)
            };
            if !follows {
                return Ok(None);
            }
        }
        if self.placement.is_sparse() {
            return Ok(None);
        }
        let restructured = !edited.made.is_empty() || !edited.gone.is_empty();
        // A list can number its items without a node of its own.
        for id in &edited.rebuilt {
            self.numbered.remove(id);
        }
        let mut patch = A11yPatch::default();
        let mut old_runs = Vec::new();
        for &(id, ax) in &edited.gone {
            self.forget(id, &mut old_runs);
            let generated = self.generated.remove(&id).into_iter().flatten();
            patch.retired.push(ax);
            patch
                .retired
                .extend(generated.filter_map(|g| Some(g.node?.0)));
        }
        for made in edited.made.iter().filter(|made| made.fresh) {
            self.forget(made.id, &mut old_runs);
            let outer = self.placement.nodes[&made.parent] as usize;
            self.placement
                .add(geometry, made.id, outer, &layout.out.table_parts);
        }
        let Some(mut moved) = self.moved(geometry, layout, &edited.rebuilt) else {
            return Ok(None);
        };
        let places = &mut self.placement.places(geometry);
        moved.elements.extend(self.placement.follow(places));
        moved.elements.sort_unstable();
        moved.elements.dedup();
        let mut made: HashSet<_> = edited.made.iter().map(|made| made.id).collect();
        for &owner in &moved.owners {
            if self.placement.nodes.contains_key(&owner) && made.insert(owner) {
                edited.made.push(semantics.compose(document, owner));
            }
        }
        let mut old_generated = std::mem::take(&mut moved.dropped);
        let mut generated = BTreeSet::new();
        for id in &made {
            for g in self.generated.get_mut(id).into_iter().flatten() {
                old_generated.extend(g.node.take().map(|(id, _)| id));
                generated.insert(g.fragment);
            }
        }
        moved.paragraphs.extend(touched);
        moved.paragraphs.sort_unstable();
        moved.paragraphs.dedup();
        let (mut texts, fields): (BTreeSet<_>, BTreeSet<_>) =
            edited.nodes.iter().partition(|&&id| document.is_text(id));
        moved.elements.retain(|owner| !fields.contains(owner));
        moved.elements.extend(fields);
        moved.elements.retain(|owner| !made.contains(owner));
        // A field that is sized without its content has no text laid out, and
        // its node shows none.
        let shows_text = |owner: &NodeId| {
            layout.out.editing.contains_key(owner)
                && crate::controls::accessible_text(document, *owner).is_some()
        };
        if moved.elements.iter().any(|owner| {
            self.placement.nodes.contains_key(owner)
                && self.nodes.get(owner).is_some_and(is_field) != shows_text(owner)
        }) {
            return Ok(None);
        }

        let is_text = |id: &NodeId| document.is_text(*id);
        // A paragraph can stay while a text in it is no longer exposed.
        let gone = edited.gone.iter().map(|(id, _)| *id);
        texts.extend(made.iter().copied().chain(gone).filter(is_text));
        let mut shifted = Vec::new();
        for &id in &moved.paragraphs {
            let old = self.paragraphs.get(&id);
            let new = flows.shown(id, geometry.tree);
            if let (Some(old), Some(new)) = (old, new)
                && Arc::ptr_eq(&old.layout, &new.layout)
                && Arc::ptr_eq(&old.sources, &new.sources)
                && old
                    .moved
                    .iter()
                    .map(|m| m.by)
                    .eq(new.moved.iter().map(|m| m.by))
                && old.runs.iter().all(|run| {
                    let space = self.placement.space_of(run.owner);
                    space.is_some_and(|space| places.plain(space, new.fragment))
                })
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
        for id in moved.paragraphs.iter().chain(&remade) {
            if (remade.contains(id) || flows.shown(*id, geometry.tree).is_none())
                && let Some(old) = self.paragraphs.remove(id)
            {
                self.unsteady.remove(&Part::Paragraph(*id));
                old_runs.extend(old.runs.iter().map(|run| run.id));
            }
        }

        for (owner, name, description) in edited.names {
            if let Some(node) = self.nodes.get_mut(&owner) {
                set_name(node, &name, &description);
            }
            if let Some(id) = semantics.id(owner) {
                patch.names.push((id, name, description));
            }
        }
        let mut tree = AccessibleDocument {
            root: self.root,
            focus: None,
            nodes: Vec::new(),
            live_relevant: BTreeMap::new(),
        };
        for made in edited.made.into_iter().filter(|made| !is_text(&made.id)) {
            self.settle_element(places, made.id, layout);
            if let Some(node) = self.nodes.get(&made.id).filter(|node| is_field(node)) {
                old_runs.extend(node.children());
            }
            tree.nodes.push((made.ax, made.node));
        }
        for &owner in &moved.elements {
            let Some(id) = semantics.id(owner) else {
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
            if let Some(id) = semantics.id(text) {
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
            Some(&TreePart {
                flows: &remade,
                generated: &generated,
            }),
        )?;
        for (id, node) in &tree.nodes {
            let Some(A11yNode::Dom(owner)) = ids.resolve(ax::TreeId::ROOT, *id) else {
                continue;
            };
            if self.placement.mover(owner.node).is_some() || is_field(node) {
                self.nodes.insert(owner.node, node.clone());
            } else if node.children().is_empty() {
                ids.finish_text_runs(owner, 0);
            }
        }
        self.numbered.extend(attached.numbered);
        self.keep_generated(attached.generated, places);
        if !old_generated.is_empty() {
            let kept: HashSet<_> = tree.nodes.iter().map(|(id, _)| *id).collect();
            for id in old_generated.into_iter().filter(|id| !kept.contains(id)) {
                if let Some(node) = ids.resolve(ax::TreeId::ROOT, id) {
                    ids.retire(node);
                    patch.retired.push(id);
                }
            }
        }
        self.keep_paragraphs(attached.runs, places, layout);
        patch.nodes = tree.nodes;
        patch
            .nodes
            .extend(self.renumber(&edited.lists, &made, places));

        for id in shifted.into_iter().filter(|id| !remade.contains(id)) {
            let flow = flows.get(id).expect("a paragraph that moved");
            let fragment = &geometry.tree.nodes[&flow.fragment];
            let runs = &self.paragraphs[&id].runs;
            for runs in runs.chunk_by(|a, b| a.owner == b.owner) {
                let owner = runs[0].owner;
                let node = semantics.id(owner).expect("a text with runs");
                let space = self.placement.nodes[&owner] as usize;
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
            let Some(fragment) = geometry.tree.nodes.get(&id) else {
                continue;
            };
            let known = self.generated.get(&fragment.owner);
            let known = known.into_iter().flatten().find(|g| g.fragment == id);
            if let Some(&(node, _)) = known.and_then(|g| g.node.as_ref()) {
                let space = self.placement.nodes[&fragment.owner] as usize;
                let bounds = self.settle_generated(places, fragment, space);
                patch.bounds.push((node, bounds));
            }
        }
        old_runs.retain(|id| ids.resolve(ax::TreeId::ROOT, *id).is_none());
        patch.retired.extend(old_runs);
        stages.end("text_and_bounds");
        if restructured {
            view.restructure(&patch, |id| self.placement.space(ids, id));
        }
        view.follow(&mut patch, places);
        stages.end("view");
        self.seen = geometry.tree.nodes.seen();
        self.removed.clear();
        Ok(Some(patch))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use vellium_types::{
        Size,
        engine::{DecodedBatch, DocumentEngine, FrameInput},
        journal::{AtomKind, Opcode, Record},
        pack::QuirksMode,
        render::{FrameTick, Viewport, resource_channel},
    };

    use super::*;
    use crate::StaticDocument;

    const ROOT: u32 = 1;
    const BODY: u32 = 2;

    fn flush(engine: &mut StaticDocument<'_>, records: &[(Opcode, u32, u32, u32)], text: &[&str]) {
        let record = |&(op, a, b, c)| Record {
            op,
            flags: 0,
            a,
            b,
            c,
        };
        let records: Vec<_> = records.iter().map(record).collect();
        let strings: Vec<Vec<u16>> = text.iter().map(|s| s.encode_utf16().collect()).collect();
        let strings: Vec<_> = strings.iter().map(Vec::as_slice).collect();
        let batch = DecodedBatch {
            records: &records,
            strings: &strings,
            staged_bytes: &[],
        };
        engine.flush(batch).unwrap();
        let now = Instant::now();
        let input = FrameInput {
            tick: FrameTick {
                sequence: 1,
                vsync: now,
                present_at: now,
                commit_deadline: now,
                viewport: Viewport {
                    css: Size {
                        width: 640.0,
                        height: 480.0,
                    },
                    device: [640, 480],
                    scale: 1.0,
                    epoch: 1,
                },
            },
            media: Default::default(),
            scroll: Default::default(),
        };
        engine.update_layout(&input).unwrap();
    }

    /// A list or an item without a node of its own leaves nothing behind.
    #[test]
    fn what_goes_leaves_no_entry_behind() {
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/pack/basic.appended.bin"
        );
        let pack = vellium_assets::Pack::open(&std::fs::File::open(fixture).unwrap()).unwrap();
        let (resources, _updates) = resource_channel();
        let mut engine = StaticDocument::blank(
            &pack,
            NodeId::from_raw(ROOT),
            QuirksMode::Standards,
            "https://app.test/".parse().unwrap(),
            resources,
        )
        .unwrap();
        let atom = |id, kind| (Opcode::DefineAtom, id, id - 10, kind as u32);
        let names = [
            "http://www.w3.org/1999/xhtml",
            "body",
            "ol",
            "li",
            "aria-hidden",
            "role",
        ];
        let start = [
            atom(10, AtomKind::Namespace),
            atom(11, AtomKind::Tag),
            atom(12, AtomKind::Tag),
            atom(13, AtomKind::Tag),
            atom(14, AtomKind::Attribute),
            atom(15, AtomKind::Attribute),
            (Opcode::CreateElement, BODY, 11, 10),
            (Opcode::Insert, ROOT, BODY, 0),
        ];
        flush(&mut engine, &start, &names);
        let mut ids = A11yNodeIds::default();
        engine
            .project_accessibility(DocumentId::ROOT, &mut ids, Default::default())
            .unwrap();
        // An item with a node in a list without one, and an item without one.
        for (list, name, value, entries) in [(20, 15, 1, (1, 1)), (30, 14, 2, (1, 0))] {
            let [item, text] = [list + 1, list + 2];
            let put = [
                (Opcode::CreateElement, list, 12, 10),
                (Opcode::CreateElement, item, 13, 10),
                (Opcode::CreateText, text, 3, 0),
                (Opcode::SetAttr, list, 15, 0),
                (Opcode::SetAttr, item, name, value),
                (Opcode::Insert, item, text, 0),
                (Opcode::Insert, list, item, 0),
                (Opcode::Insert, BODY, list, 0),
            ];
            let mut patch = |engine: &mut StaticDocument<'_>| {
                let patch = engine.accessibility_patch(&mut ids).unwrap();
                assert!(patch.is_some(), "a new projection");
            };
            flush(&mut engine, &put, &["none", "group", "true", "text"]);
            patch(&mut engine);
            let projection = |engine: &StaticDocument<'_>| {
                let tracking = engine.accessibility.as_ref().unwrap();
                let projection = tracking.projection.as_ref().unwrap();
                (projection.generated.len(), projection.numbered.len())
            };
            assert_eq!(projection(&engine), entries);
            flush(&mut engine, &[(Opcode::Remove, BODY, list, 0)], &[]);
            patch(&mut engine);
            assert_eq!(projection(&engine), (0, 0));
        }
    }
}
