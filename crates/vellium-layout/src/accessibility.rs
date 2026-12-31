// SPDX-License-Identifier: MIT
//! Attach shaped text and scroll metrics to the semantic document. All
//! coordinates come from the same fragments used for caret and range queries.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ops::Range,
    time::Instant,
};

use parley::Layout;
use vellium_mirror::Document;
use vellium_text::TextBrush;
use vellium_types::{
    DocumentId, NodeId, Point, Rect,
    a11y::{A11yNode, A11yNodeIds, AccessibleDocument, accesskit as ax},
    engine::EngineError,
    fragment::{Fragment, FragmentId},
};

use crate::{
    LayoutEngine, controls,
    query::{Area, Geometry},
    text_flow::{Displaced, FlowId},
};

mod cover;
mod patch;
mod place;
mod view;
use patch::PlacedRun;
pub(crate) use patch::Projection;
use place::Mover;
pub(crate) use place::Places;

#[derive(Default)]
pub(crate) struct Tracking {
    pub semantics: vellium_a11y::ProjectionCache,
    /// The last projection, while patches can follow it.
    pub projection: Option<Projection>,
    pub view: view::View,
}

/// The time each stage of an update took, for `VELLIUM_ENGINE_TIMINGS`.
#[derive(Default)]
pub(crate) struct Stages {
    last: Option<Instant>,
    line: String,
}

impl Stages {
    pub fn new(measure: bool) -> Self {
        Self {
            last: measure.then(Instant::now),
            line: String::new(),
        }
    }

    pub fn end(&mut self, stage: &str) {
        if let Some(last) = &mut self.last {
            let now = Instant::now();
            let time = (now - std::mem::replace(last, now)).as_micros();
            self.line.push_str(&format!(" {stage}_us={time}"));
        }
    }

    pub fn print(&self, update: &str, nodes: usize) {
        if self.last.is_some() {
            eprintln!("vellium-accessibility {update}{} nodes={nodes}", self.line);
        }
    }
}

/// The spaces the bounds of a projection are in.
#[derive(Default)]
pub(crate) struct Placement {
    /// Each after the one around it. One that is gone leaves its place, as
    /// the nodes know their spaces by index.
    movers: Vec<Option<Mover>>,
    /// The spaces of the exposed DOM nodes, by index into the movers: the one
    /// inside a mover for its own node, as its transform moves its bounds too.
    nodes: HashMap<NodeId, u32>,
}

/// What a projection got from the layout.
#[derive(Default)]
pub(crate) struct Attached {
    runs: HashMap<FlowId, Vec<PlacedRun>>,
    /// The markers and pseudo-elements that have a node, with their text.
    generated: Vec<(ax::NodeId, FragmentId, Box<str>)>,
    /// The lists that number their items.
    numbered: HashSet<NodeId>,
}

/// What a part of a projection takes from the layout.
pub(crate) struct Part<'a> {
    /// The paragraphs that its texts are in.
    flows: &'a BTreeSet<FlowId>,
    /// The markers and pseudo-elements to put in the nodes that own them.
    generated: &'a BTreeSet<FragmentId>,
}

fn exhausted(what: &str) -> EngineError {
    EngineError::Resource(format!("accessibility {what} IDs exhausted"))
}

struct Unit {
    bytes: Range<usize>,
    source: Range<u32>,
    x: f32,
    width: f32,
    word: bool,
}

struct Run {
    owner: NodeId,
    /// Its paragraph, if it is not in a field.
    flow: Option<FlowId>,
    rect: Rect,
    node: ax::Node,
    offsets: Vec<u32>,
    bytes: Vec<usize>,
    line: usize,
    visual_x: f32,
}

struct Paragraph<'a> {
    layout: &'a Layout<TextBrush>,
    text: &'a str,
    origin: Point,
    fragment: &'a Fragment,
    flow: Option<FlowId>,
    /// What relative inline boxes move.
    moved: &'a [Displaced],
    /// How many lines the paragraphs before it have.
    line_base: usize,
    placement: &'a Placement,
}

impl Paragraph<'_> {
    /// The runs of the text that has a node.
    fn runs(
        &self,
        places: &mut Places<'_>,
        source: impl Fn(Range<usize>) -> Option<(NodeId, Range<u32>, usize)>,
    ) -> Vec<Run> {
        let mut runs = Vec::new();
        for (line_index, line) in self.layout.lines().enumerate() {
            let metrics = line.metrics();
            let mut x = metrics.inline_min_coord + metrics.offset;
            for shaped in line.runs() {
                let mut units = Vec::new();
                for cluster in shaped.visual_clusters() {
                    let bytes = cluster.text_range();
                    let width = cluster.advance();
                    let mut start = bytes.start;
                    while start < bytes.end && bytes.end <= self.text.len() {
                        let Some((owner, offsets, end)) = source(start..bytes.end) else {
                            break;
                        };
                        if end <= start {
                            break;
                        }
                        units.push((
                            owner,
                            Unit {
                                bytes: start..end,
                                source: offsets,
                                x,
                                width,
                                word: start == bytes.start
                                    && cluster.is_word_boundary()
                                    && !cluster.is_space_or_nbsp(),
                            },
                        ));
                        start = end;
                    }
                    x += width;
                }
                x += shaped.hyphen_advance().unwrap_or(0.0);
                units.sort_by_key(|(_, unit)| unit.bytes.start);
                let mut pending = Vec::new();
                for (owner, unit) in units {
                    // A character length is a UTF-8 byte count stored in a u8.
                    // Split an oversized cluster only at scalar boundaries and
                    // snap synthetic interior endpoints to its real caret stops.
                    let mut start = unit.bytes.start;
                    while start < unit.bytes.end {
                        let mut end = (start + 255).min(unit.bytes.end);
                        while !self.text.is_char_boundary(end) {
                            end -= 1;
                        }
                        if pending.len() == 255
                            || pending.last().is_some_and(|(id, _)| *id != owner)
                        {
                            runs.extend(self.finish(
                                places,
                                &pending,
                                line_index,
                                shaped.is_rtl(),
                                metrics,
                            ));
                            pending.clear();
                        }
                        let offset = if end == unit.bytes.end {
                            unit.source.end
                        } else {
                            unit.source.start
                        };
                        pending.push((
                            owner,
                            Unit {
                                bytes: start..end,
                                source: unit.source.start..offset,
                                x: unit.x,
                                width: if start == unit.bytes.start {
                                    unit.width
                                } else {
                                    0.
                                },
                                word: start == unit.bytes.start && unit.word,
                            },
                        ));
                        start = end;
                    }
                }
                if !pending.is_empty() {
                    runs.extend(self.finish(
                        places,
                        &pending,
                        line_index,
                        shaped.is_rtl(),
                        metrics,
                    ));
                }
            }
        }
        runs
    }

    fn finish(
        &self,
        places: &mut Places<'_>,
        units: &[(NodeId, Unit)],
        line: usize,
        rtl: bool,
        metrics: &parley::layout::LineMetrics,
    ) -> Option<Run> {
        let space = self.placement.space_of(units[0].0)?;
        let first = &units[0].1;
        let left = units.iter().map(|(_, u)| u.x).fold(f32::INFINITY, f32::min);
        let right = units
            .iter()
            .map(|(_, u)| u.x + u.width)
            .fold(f32::NEG_INFINITY, f32::max);
        let mut node = ax::Node::new(ax::Role::TextRun);
        let mut value = String::new();
        let mut offsets = vec![first.source.start];
        let mut bytes = vec![first.bytes.start];
        let mut lengths = Vec::new();
        let mut words = Vec::new();
        let mut positions = Vec::new();
        let mut widths = Vec::new();
        for (i, (_, u)) in units.iter().enumerate() {
            value.push_str(&self.text[u.bytes.clone()]);
            lengths.push(u.bytes.len() as u8);
            if u.word {
                words.push(i as u8);
            }
            offsets.push(u.source.end);
            bytes.push(u.bytes.end);
            positions.push(if rtl {
                right - u.x - u.width
            } else {
                u.x - left
            });
            widths.push(u.width);
        }
        let by = crate::text_flow::moved_at(self.moved, line, first.bytes.start)
            .map_or(Point::default(), |moved| moved.by);
        let rect = Rect::new(
            by.x + left,
            by.y + metrics.content_block_min_coord,
            right - left,
            metrics.content_block_max_coord - metrics.content_block_min_coord,
        );
        let place = places.run(space, self.fragment, self.origin, rect);
        node.set_bounds(place.bounds);
        if let Some(transform) = place.transform {
            node.set_transform(transform);
        }
        for v in positions.iter_mut().chain(&mut widths) {
            *v *= place.scale;
        }
        node.set_value(value);
        node.set_character_lengths(lengths);
        node.set_word_starts(words);
        node.set_character_positions(positions);
        node.set_character_widths(widths);
        node.set_text_direction(if rtl {
            ax::TextDirection::RightToLeft
        } else {
            ax::TextDirection::LeftToRight
        });
        Some(Run {
            owner: units[0].0,
            flow: self.flow,
            rect,
            node,
            offsets,
            bytes,
            line: self.line_base + line,
            visual_x: left,
        })
    }
}

impl Placement {
    pub fn places<'a>(&self, geometry: &'a Geometry<'a>) -> Places<'a> {
        Places::new(geometry, &self.movers)
    }

    /// The box of a node that moves what is in it.
    fn mover(&self, owner: NodeId) -> Option<&Mover> {
        self.movers
            .get(self.space_of(owner)?)?
            .as_ref()
            .filter(|mover| mover.owner == owner)
    }

    /// Adds a DOM node in the space `outer`, and a space for what is in it if
    /// it moves that. Returns the space inside.
    fn add(
        &mut self,
        geometry: &Geometry<'_>,
        owner: NodeId,
        outer: usize,
        parts: &crate::table::Parts,
    ) -> usize {
        let mut space = outer;
        if let Some(mover) = Mover::of(geometry, owner, outer, parts) {
            space = self.movers.len();
            self.movers.push(Some(mover));
        }
        self.nodes.insert(owner, space as u32);
        space
    }

    fn remove(&mut self, owner: NodeId) {
        if self.mover(owner).is_some() {
            let space = self.nodes[&owner] as usize;
            self.movers[space] = None;
        }
        self.nodes.remove(&owner);
    }

    /// Notes the transforms of the movers, and returns the owners of those with
    /// another one than the last time.
    fn follow(&mut self, places: &Places<'_>) -> Vec<NodeId> {
        let mut changed = Vec::new();
        for (space, mover) in self.movers.iter_mut().enumerate() {
            let Some(mover) = mover else { continue };
            let transform = places.transform(space);
            if std::mem::replace(&mut mover.placed, transform) != transform {
                changed.push(mover.owner);
            }
        }
        changed
    }

    /// Whether most of the movers are gone.
    fn is_sparse(&self) -> bool {
        self.movers.len() > 64 && self.movers.iter().flatten().count() < self.movers.len() / 2
    }

    fn space_of(&self, owner: NodeId) -> Option<usize> {
        self.nodes.get(&owner).map(|&space| space as usize)
    }

    /// The space of a DOM node, and of what is in it.
    pub fn space(&self, ids: &A11yNodeIds, id: ax::NodeId) -> Option<usize> {
        match ids.resolve(ax::TreeId::ROOT, id)? {
            A11yNode::Dom(owner) => self.space_of(owner.node),
            _ => None,
        }
    }

    /// Gives every node of a tree its space, from the document's down.
    pub fn of(
        tree: &AccessibleDocument,
        ids: &A11yNodeIds,
        geometry: &Geometry<'_>,
        parts: &crate::table::Parts,
    ) -> Self {
        let index: HashMap<_, _> = tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
        let mut placement = Self {
            movers: vec![Some(Mover {
                owner: geometry.document.root(),
                fragment: geometry.tree.root,
                outer: 0,
                resizes: false,
                placed: None,
            })],
            nodes: HashMap::with_capacity(tree.nodes.len()),
        };
        let mut pending = vec![(tree.root, 0)];
        while let Some((id, outer)) = pending.pop() {
            let mut space = outer;
            if let Some(A11yNode::Dom(owner)) = ids.resolve(ax::TreeId::ROOT, id) {
                let owner = owner.node;
                if id == tree.root {
                    placement.nodes.insert(owner, 0);
                } else {
                    space = placement.add(geometry, owner, outer, parts);
                }
            }
            pending.extend(index[&id].children().iter().map(|&child| (child, space)));
        }
        placement
    }
}

/// The text of the marker of a list item, with the numbers of the lists seen
/// so far.
fn marker_text(
    document: &Document,
    owner: NodeId,
    ordinals: &mut HashMap<NodeId, HashMap<NodeId, i32>>,
) -> Option<String> {
    let css = document.computed_style(owner)?;
    let label = crate::markers::label(document, owner, &css, || {
        let list = document.parent(owner)?;
        ordinals
            .entry(list)
            .or_insert_with(|| crate::markers::ordinals(document, list))
            .get(&owner)
            .copied()
    })?;
    Some(label.text().into())
}

/// Gives the nodes of a tree their places and their text, or those of a part
/// of it.
pub(crate) fn attach(
    tree: &mut AccessibleDocument,
    document: DocumentId,
    ids: &mut A11yNodeIds,
    placement: &Placement,
    places: &mut Places<'_>,
    layout: &LayoutEngine,
    part: Option<&Part<'_>>,
) -> Result<Attached, EngineError> {
    let geometry = places.geometry;
    let mut attached = Attached::default();
    let space_of = |owner| placement.nodes[&owner] as usize;
    let mut owners = BTreeMap::new();
    for (i, (ax, node)) in tree.nodes.iter_mut().enumerate() {
        let Some(A11yNode::Dom(target)) = ids.resolve(ax::TreeId::ROOT, *ax) else {
            continue;
        };
        owners.insert(target.node, i);
        if geometry.document.html_element(target.node).is_some() {
            node.add_action(ax::Action::ScrollIntoView);
            node.add_action(ax::Action::ScrollToPoint);
        }
        let space = space_of(target.node);
        node.set_bounds(places.element(space, target.node, &layout.out.table_parts));
        if placement.mover(target.node).is_some() {
            match places.transform(space) {
                Some(transform) => node.set_transform(transform),
                None => node.clear_transform(),
            }
        }
        let fragment = if *ax == tree.root {
            Some(geometry.viewport())
        } else {
            geometry.boxes(target.node).find(|f| f.scroll.is_some())
        };
        if let Some(scroll) = fragment.and_then(|f| f.scroll.as_deref()) {
            let min = crate::scroll::clamp(
                scroll,
                Point {
                    x: f32::MIN,
                    y: f32::MIN,
                },
            );
            let max = crate::scroll::clamp(
                scroll,
                Point {
                    x: f32::MAX,
                    y: f32::MAX,
                },
            );
            // A patch starts with the node it had.
            node.clear_scroll_x();
            node.clear_scroll_x_min();
            node.clear_scroll_x_max();
            node.clear_scroll_y();
            node.clear_scroll_y_min();
            node.clear_scroll_y_max();
            for action in [
                ax::Action::SetScrollOffset,
                ax::Action::ScrollLeft,
                ax::Action::ScrollRight,
                ax::Action::ScrollUp,
                ax::Action::ScrollDown,
            ] {
                node.remove_action(action);
            }
            if min != max {
                node.add_action(ax::Action::SetScrollOffset);
            }
            if scroll.offset.x > min.x {
                node.add_action(ax::Action::ScrollLeft);
            }
            if scroll.offset.x < max.x {
                node.add_action(ax::Action::ScrollRight);
            }
            if scroll.offset.y > min.y {
                node.add_action(ax::Action::ScrollUp);
            }
            if scroll.offset.y < max.y {
                node.add_action(ax::Action::ScrollDown);
            }
            if scroll.scroll_x {
                node.set_scroll_x(scroll.offset.x.into());
                node.set_scroll_x_min(min.x.into());
                node.set_scroll_x_max(max.x.into());
            }
            if scroll.scroll_y {
                node.set_scroll_y(scroll.offset.y.into());
                node.set_scroll_y_min(min.y.into());
                node.set_scroll_y_max(max.y.into());
            }
        }
    }
    let mut ordinals = HashMap::new();
    let fragments: &mut dyn Iterator<Item = &Fragment> = match part {
        Some(part) => &mut part.generated.iter().map(|id| &geometry.tree.nodes[id]),
        None => &mut geometry.tree.nodes.values(),
    };
    for fragment in fragments {
        use vellium_types::fragment::FragmentKind;
        let Some(&index) = owners.get(&fragment.owner) else {
            continue;
        };
        let owner = document.node(fragment.owner);
        let (role, key, text) = match fragment.kind {
            FragmentKind::Marker => (
                ax::Role::ListMarker,
                A11yNode::ListMarker(owner),
                marker_text(geometry.document, owner.node, &mut ordinals).unwrap_or_default(),
            ),
            kind @ (FragmentKind::Before | FragmentKind::After) => {
                let before = kind == FragmentKind::Before;
                (
                    ax::Role::Label,
                    if before {
                        A11yNode::Before(owner)
                    } else {
                        A11yNode::After(owner)
                    },
                    vellium_a11y::generated_text(geometry.document, owner.node, before),
                )
            }
            _ => continue,
        };
        if text.is_empty() {
            continue;
        }
        let id = ids.id_for(key).ok_or_else(|| exhausted("generated node"))?;
        attached
            .generated
            .push((id, fragment.id, text.as_str().into()));
        let parent = &mut tree.nodes[index].1;
        if fragment.kind == FragmentKind::After {
            parent.push_child(id);
        } else {
            let mut children = parent.children().to_vec();
            let position = usize::from(
                fragment.kind == FragmentKind::Before
                    && children.first().is_some_and(|id| {
                        matches!(
                            ids.resolve(ax::TreeId::ROOT, *id),
                            Some(A11yNode::ListMarker(_))
                        )
                    }),
            );
            children.insert(position, id);
            parent.set_children(children);
        }
        let mut node = ax::Node::new(role);
        node.set_value(text);
        node.set_bounds(places.rects(
            space_of(fragment.owner),
            &[Area::own(fragment, fragment.border_box)],
        ));
        tree.nodes.push((id, node));
    }
    attached.numbered.extend(ordinals.into_keys());
    let mut runs = Vec::new();
    let mut line_base = 0;
    let mut selections = BTreeMap::new();
    let fields: &mut dyn Iterator<Item = _> = if part.is_some() {
        &mut owners
            .keys()
            .filter_map(|id| layout.out.editing.get_key_value(id))
    } else {
        &mut layout.out.editing.iter()
    };
    for (&owner, field) in fields {
        let Some(&index) = owners.get(&owner) else {
            continue;
        };
        let Some(text) = controls::accessible_text(geometry.document, owner) else {
            continue;
        };
        let fragment = &geometry.tree.nodes[&field.fragment];
        let p = Paragraph {
            text: &text,
            layout: &field.layout,
            origin: field.origin,
            fragment,
            flow: None,
            moved: &[],
            line_base,
            placement,
        };
        let mut field_runs = p.runs(places, |bytes| {
            Some((
                owner,
                field.positions.source_at_byte(bytes.start)
                    ..field.positions.source_at_byte(bytes.end),
                bytes.end,
            ))
        });
        // Placeholders are outside the editable value. An empty field still
        // needs a real endpoint for the caret and select-all actions.
        if field_runs.is_empty() || text.ends_with('\n') {
            let mut node = ax::Node::new(ax::Role::TextRun);
            node.set_value("");
            node.set_character_lengths(Vec::new());
            let end = field.positions.source_at_byte(text.len());
            let rect = field.caret(end);
            let place = places.run(space_of(owner), fragment, Point::default(), rect);
            node.set_bounds(place.bounds);
            if let Some(transform) = place.transform {
                node.set_transform(transform);
            }
            field_runs.push(Run {
                owner,
                flow: None,
                rect,
                node,
                offsets: vec![end],
                bytes: vec![text.len()],
                line: line_base + field.layout.len(),
                visual_x: 0.,
            });
        }
        let node = &mut tree.nodes[index].1;
        node.set_value(text);
        if !node.is_disabled() {
            node.add_action(ax::Action::SetTextSelection);
            if !node.is_read_only() {
                node.add_action(ax::Action::ReplaceSelectedText);
            }
        }
        selections.insert(owner, field.positions.selection_bytes());
        runs.extend(field_runs);
        line_base += field.layout.len() + 1;
    }
    let paragraphs: &mut dyn Iterator<Item = _> = match part {
        Some(part) => &mut part.flows.iter().copied(),
        None => &mut layout.out.flows.painted(geometry.tree),
    };
    for id in paragraphs {
        let flow = layout.out.flows.get(id).expect("a painted paragraph");
        let fragment = &geometry.tree.nodes[&flow.fragment];
        let p = Paragraph {
            text: &flow.text,
            layout: &flow.layout,
            origin: flow.origin,
            fragment,
            flow: Some(id),
            moved: &flow.moved,
            line_base,
            placement,
        };
        runs.extend(p.runs(places, |bytes| {
            let (i, first) = flow.sources.at_byte(bytes.start)?;
            if !geometry.document.is_text(first.range.node)
                || first.range.start_utf16 == first.range.end_utf16
            {
                return None;
            }
            let mut end_offset = first.range.end_utf16;
            let mut end = bytes.end;
            for s in flow.sources.range(i + 1..flow.sources.len()) {
                if s.byte as usize >= bytes.end {
                    break;
                }
                if s.range.node != first.range.node {
                    end = s.byte as usize;
                    break;
                }
                end_offset = s.range.end_utf16;
            }
            Some((first.range.node, first.range.start_utf16..end_offset, end))
        }));
        line_base += flow.layout.len() + 1;
    }
    runs.sort_by_key(|r| (r.owner, r.offsets[0], r.bytes[0]));
    let mut lines = BTreeMap::<_, Vec<_>>::new();
    for group in runs.chunk_by(|a, b| a.owner == b.owner) {
        let owner = group[0].owner;
        let index = owners[&owner];
        let mut children = Vec::new();
        let mut positions = Vec::new();
        let mut bounds: Option<ax::Rect> = None;
        let mut value = String::new();
        for (ordinal, run) in group.iter().enumerate() {
            let text = run.node.value().unwrap_or_default();
            let id = ids
                .text_run(document.node(owner), ordinal, text, &run.offsets)
                .ok_or_else(|| exhausted("text run"))?;
            children.push(id);
            if let Some(flow) = run.flow {
                attached.runs.entry(flow).or_default().push(PlacedRun {
                    id,
                    owner,
                    rect: run.rect,
                });
            }
            positions.extend(
                run.bytes
                    .iter()
                    .enumerate()
                    .map(|(character_index, &byte)| {
                        (
                            byte,
                            ax::TextPosition {
                                node: id,
                                character_index,
                            },
                        )
                    }),
            );
            value.push_str(text);
            if let Some(r) = run.node.bounds() {
                let r = run.node.transform().map_or(r, |t| t.transform_rect_bbox(r));
                bounds = Some(bounds.map_or(r, |b| b.union(r)));
            }
            // A line break has no width and starts where the text beside it does.
            let place = (run.visual_x, run.rect.size.width, run.bytes[0]);
            let line = lines.entry(run.line).or_default();
            line.push((place, tree.nodes.len(), id));
            tree.nodes.push((id, run.node.clone()));
        }
        let node = &mut tree.nodes[index].1;
        ids.finish_text_runs(document.node(owner), children.len());
        node.set_children(children);
        if let Some(&(anchor, focus)) = selections.get(&owner) {
            let position = |byte| {
                let i = positions
                    .partition_point(|(b, _)| *b <= byte)
                    .saturating_sub(1);
                positions[i].1
            };
            node.set_text_selection(ax::TextSelection {
                anchor: position(anchor),
                focus: position(focus),
            });
        } else {
            node.set_value(value);
            if let Some(rect) = bounds {
                node.set_bounds(rect);
            }
        }
    }
    for line in lines.values_mut() {
        line.sort_by(|((x, width, byte), ..), (other, ..)| {
            let by_place = x.total_cmp(&other.0).then(width.total_cmp(&other.1));
            by_place.then(byte.cmp(&other.2))
        });
        for pair in line.windows(2) {
            tree.nodes[pair[0].1].1.set_next_on_line(pair[1].2);
            tree.nodes[pair[1].1].1.set_previous_on_line(pair[0].2);
        }
    }
    Ok(attached)
}
