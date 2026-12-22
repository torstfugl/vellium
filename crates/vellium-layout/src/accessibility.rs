// SPDX-License-Identifier: MIT
//! Attach shaped text and scroll metrics to the semantic document. All
//! coordinates come from the same fragments used for caret and range queries.

use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
};

use parley::Layout;
use vellium_text::TextBrush;
use vellium_types::{
    DocumentId, NodeId, Point, Rect,
    a11y::{A11yNode, A11yNodeIds, AccessibleDocument, accesskit as ax},
    engine::EngineError,
    fragment::Fragment,
};

use crate::{LayoutEngine, controls, query::Geometry};

mod place;
mod view;
pub(crate) use place::Scroller;
use place::{Places, scrolls};

#[derive(Default)]
pub(crate) struct Tracking {
    pub semantics: vellium_a11y::ProjectionCache,
    pub fields: BTreeMap<NodeId, (ax::NodeId, ax::Node)>,
    pub only_field_layout: bool,
    pub placement: Placement,
    pub view: view::View,
}

/// The spaces the bounds of a projection are in.
#[derive(Default)]
pub(crate) struct Placement {
    pub scrollers: Vec<Scroller>,
    /// The space of each exposed DOM node, an index into `scrollers`: the
    /// one inside a scroll container for its own node, as its transform
    /// moves its bounds too.
    pub spaces: HashMap<NodeId, usize>,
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
    spaces: &'a HashMap<NodeId, usize>,
}

impl Paragraph<'_> {
    /// The runs of the text that has a node.
    fn runs(
        &self,
        places: &mut Places<'_>,
        line_base: usize,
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
                                line_base + line_index,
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
                        line_base + line_index,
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
        let space = *self.spaces.get(&units[0].0)?;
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
        let place = places.run(
            space,
            self.fragment,
            Rect::new(
                self.origin.x + left,
                self.origin.y + metrics.content_block_min_coord,
                right - left,
                metrics.content_block_max_coord - metrics.content_block_min_coord,
            ),
        );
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
            node,
            offsets,
            bytes,
            line,
            visual_x: left,
        })
    }
}

impl Tracking {
    /// Has AccessKit look again at the nodes that came in or out of view.
    pub fn follow_view(
        &mut self,
        tree: &mut AccessibleDocument,
        plane: ax::Affine,
        ids: &A11yNodeIds,
        geometry: &Geometry<'_>,
    ) {
        let places = Places::new(geometry, &self.placement.scrollers);
        self.view.project(tree, plane, &places, |id| {
            match ids.resolve(ax::TreeId::ROOT, id)? {
                A11yNode::Dom(owner) => self.placement.spaces.get(&owner.node).copied(),
                _ => None,
            }
        });
    }
}

impl Placement {
    /// Gives every node of a tree its space, from the document's down.
    pub fn of(tree: &AccessibleDocument, ids: &A11yNodeIds, geometry: &Geometry<'_>) -> Self {
        let index: HashMap<_, _> = tree.nodes.iter().map(|(id, node)| (*id, node)).collect();
        let mut placement = Self {
            scrollers: vec![Scroller {
                owner: geometry.document.root(),
                fragment: geometry.tree.root,
                outer: 0,
            }],
            spaces: HashMap::with_capacity(tree.nodes.len()),
        };
        let mut pending = vec![(tree.root, 0)];
        while let Some((id, outer)) = pending.pop() {
            let mut space = outer;
            if let Some(A11yNode::Dom(owner)) = ids.resolve(ax::TreeId::ROOT, id) {
                let owner = owner.node;
                if id != tree.root
                    && let Some(fragment) = geometry.boxes(owner).find(|f| scrolls(f).is_some())
                {
                    space = placement.scrollers.len();
                    placement.scrollers.push(Scroller {
                        owner,
                        fragment: fragment.id,
                        outer,
                    });
                }
                placement.spaces.insert(owner, space);
            }
            pending.extend(index[&id].children().iter().map(|&child| (child, space)));
        }
        placement
    }
}

pub(crate) fn attach(
    tree: &mut AccessibleDocument,
    document: DocumentId,
    ids: &mut A11yNodeIds,
    placement: &Placement,
    geometry: &Geometry<'_>,
    layout: &LayoutEngine,
    fields_only: bool,
) -> Result<(), EngineError> {
    let places = &mut Places::new(geometry, &placement.scrollers);
    let spaces = &placement.spaces;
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
        let space = spaces[&target.node];
        node.set_bounds(places.element(space, target.node, &layout.out.table_parts));
        if placement.scrollers[space].owner == target.node {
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
            // A local field edit starts with its previously exposed node.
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
    if !fields_only {
        let mut ordinals = HashMap::new();
        for fragment in geometry.tree.nodes.values() {
            use vellium_types::fragment::FragmentKind;
            let Some(&index) = owners.get(&fragment.owner) else {
                continue;
            };
            let owner = document.node(fragment.owner);
            let (role, key, text) = match fragment.kind {
                FragmentKind::Marker => {
                    let Some(css) = geometry.document.computed_style(owner.node) else {
                        continue;
                    };
                    (
                        ax::Role::ListMarker,
                        A11yNode::ListMarker(owner),
                        crate::boxes::marker_label(&css, || {
                            let list = geometry.document.parent(owner.node)?;
                            ordinals
                                .entry(list)
                                .or_insert_with(|| crate::boxes::ordinals(geometry.document, list))
                                .get(&owner.node)
                                .copied()
                        })
                        .unwrap_or_default(),
                    )
                }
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
            let id = ids.id_for(key).ok_or_else(|| {
                EngineError::Resource("accessibility generated node IDs exhausted".into())
            })?;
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
            node.set_bounds(
                places.rects(spaces[&fragment.owner], &[(fragment, fragment.border_box)]),
            );
            tree.nodes.push((id, node));
        }
    }
    let mut runs = Vec::new();
    let mut line_base = 0;
    let mut selections = BTreeMap::new();
    let fields: &mut dyn Iterator<Item = _> = if fields_only {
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
            spaces,
        };
        let mut field_runs = p.runs(places, line_base, |bytes| {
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
            let place = places.run(spaces[&owner], fragment, field.caret(end));
            node.set_bounds(place.bounds);
            if let Some(transform) = place.transform {
                node.set_transform(transform);
            }
            field_runs.push(Run {
                owner,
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
    let paragraphs = if fields_only {
        Vec::new()
    } else {
        layout.out.flows.in_order(geometry.tree)
    };
    for flow in paragraphs {
        let fragment = &geometry.tree.nodes[&flow.fragment];
        let p = Paragraph {
            text: &flow.text,
            layout: &flow.layout,
            origin: flow.origin,
            fragment,
            spaces,
        };
        runs.extend(p.runs(places, line_base, |bytes| {
            let i = flow
                .sources
                .binary_search_by_key(&bytes.start, |s| s.byte as usize)
                .ok()?;
            let first = &flow.sources[i];
            if !geometry.document.is_text(first.range.node)
                || first.range.start_utf16 == first.range.end_utf16
            {
                return None;
            }
            let mut end_offset = first.range.end_utf16;
            let mut end = bytes.end;
            for s in &flow.sources[i + 1..] {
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
                .ok_or_else(|| {
                    EngineError::Resource("accessibility text run IDs exhausted".into())
                })?;
            children.push(id);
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
            lines
                .entry(run.line)
                .or_default()
                .push((run.visual_x, tree.nodes.len(), id));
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
        line.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in line.windows(2) {
            tree.nodes[pair[0].1].1.set_next_on_line(pair[1].2);
            tree.nodes[pair[1].1].1.set_previous_on_line(pair[0].2);
        }
    }
    Ok(())
}

/// The engine's textarea patch replaces only these editing fragments. Keep
/// all other names, geometry, line links and run maps from the last layout.
pub(crate) fn patch_fields(
    cached: &mut BTreeMap<NodeId, (ax::NodeId, ax::Node)>,
    placement: &Placement,
    owners: &std::collections::BTreeSet<NodeId>,
    document: DocumentId,
    ids: &mut A11yNodeIds,
    geometry: &Geometry<'_>,
    layout: &LayoutEngine,
) -> Result<vellium_types::a11y::A11yFieldPatch, EngineError> {
    let root = ids
        .id_for(A11yNode::Dom(document.node(geometry.document.root())))
        .ok_or_else(|| EngineError::Resource("accessibility node IDs exhausted".into()))?;
    let mut fields = AccessibleDocument {
        root,
        focus: None,
        nodes: owners.iter().map(|owner| cached[owner].clone()).collect(),
        live_relevant: BTreeMap::new(),
    };
    let mut old_runs: Vec<_> = fields
        .nodes
        .iter()
        .flat_map(|(_, node)| node.children().iter().copied())
        .filter(|id| {
            matches!(
                ids.resolve(ax::TreeId::ROOT, *id),
                Some(A11yNode::TextRun { .. })
            )
        })
        .collect();
    attach(
        &mut fields,
        document,
        ids,
        placement,
        geometry,
        layout,
        true,
    )?;
    for (owner, field) in owners.iter().zip(&fields.nodes) {
        cached.insert(*owner, field.clone());
    }
    old_runs.retain(|id| ids.resolve(ax::TreeId::ROOT, *id).is_none());
    Ok(vellium_types::a11y::A11yFieldPatch {
        nodes: fields.nodes,
        retired: old_runs,
    })
}
