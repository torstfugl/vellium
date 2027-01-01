// SPDX-License-Identifier: MIT
//! Maps DOM text positions to the inline layouts that rendered them and
//! back, for `Range.getClientRects()` and `caretPositionFromPoint()`.
//!
//! Fragment emission shares each paragraph's Parley layout and source map.
//! The index from Text nodes and line fragments to paragraphs follows every
//! paragraph that comes, goes or moves.

pub(crate) mod movement;
pub(crate) mod selectability;
pub(crate) mod selection;

use std::{collections::BTreeSet, ops::Range, rc::Rc, sync::Arc};

use parley::{Layout, Line, PositionedLayoutItem};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use vellium_mirror::Document;
use vellium_text::TextBrush;
use vellium_types::{
    NodeId, Point, Rect,
    fragment::{
        DisplayKind, Fragment, FragmentContent, FragmentId, FragmentKind, FragmentTree,
        PositionKind, shrink_emptied,
    },
    pages::Pages,
};

use crate::{
    late::Missing,
    query::Geometry,
    sources::{Source, Sources},
};

/// A DOM position: a Text node and UTF-16 offset, or a node and child index.
pub(crate) type Caret = (NodeId, u32);

/// One inline formatting context as it was laid out.
#[derive(Debug)]
pub(crate) struct Flow {
    /// The paragraph's box in the box tree.
    pub inline: crate::Id,
    /// The box whose content holds the line fragments.
    pub fragment: FragmentId,
    /// The layout origin, unscrolled, in the space of the fragment that
    /// holds the flow.
    pub origin: Point,
    /// The painted line fragments, in order.
    pub lines: Box<[FragmentId]>,
    /// What relative inline boxes move, in the order of the text.
    pub moved: Rc<[Displaced]>,
    pub layout: Arc<Layout<TextBrush>>,
    pub text: Arc<String>,
    pub sources: Arc<Sources>,
    /// Collapsible white space: the space a soft wrap leaves at the end of
    /// a line takes no width, as Chromium removes it.
    pub collapsible: Collapsible,
}

/// Where the white space of a paragraph collapses.
#[derive(Debug, Default)]
pub(crate) struct Collapsible {
    /// Whether it does in the paragraph's own style.
    pub own: bool,
    /// The text inside that differs from that, in order.
    pub others: Box<[Range<usize>]>,
}

impl Collapsible {
    pub fn at(&self, byte: usize) -> bool {
        let next = self.others.partition_point(|other| other.end <= byte);
        self.own
            != self
                .others
                .get(next)
                .is_some_and(|other| other.contains(&byte))
    }
}

/// Text or a box on a line that a relative inline box moves.
#[derive(Debug)]
pub(crate) struct Displaced {
    pub line: usize,
    pub bytes: Range<usize>,
    pub by: Point,
    /// The relative inline box's fragment on the line.
    pub fragment: FragmentId,
}

/// What moves the text at `byte` of a line.
pub(crate) fn moved_at(moved: &[Displaced], line: usize, byte: usize) -> Option<&Displaced> {
    let after = moved.partition_point(|moved| (moved.line, moved.bytes.start) <= (line, byte));
    moved[..after]
        .last()
        .filter(|moved| moved.line == line && moved.bytes.contains(&byte))
}

pub(crate) type FlowId = u32;

#[derive(Debug, Default)]
pub(crate) struct Flows {
    flows: Pages<Flow>,
    last: FlowId,
    /// Each run of one node's sources in a flow.
    texts: FxHashMap<NodeId, Places>,
    lines: Pages<FlowId>,
    movement: Option<movement::Navigation>,
    changes: FlowChanges,
    /// The paragraphs that came, went or moved, while something follows them.
    touched: Option<BTreeSet<FlowId>>,
    pub missing: Rc<Missing>,
}

/// What happened to paragraphs since the last `take_changes`.
#[derive(Debug, Default)]
pub(crate) struct FlowChanges {
    pub emitted: FxHashSet<FlowId>,
    pub moved: FxHashSet<FlowId>,
    pub removed: BTreeSet<FlowId>,
}

/// Where the text of a node is. That mostly is one place.
type Places = SmallVec<[(FlowId, Range<u32>); 1]>;

impl std::ops::Index<FlowId> for Flows {
    type Output = Flow;
    fn index(&self, id: FlowId) -> &Flow {
        self.get(id).expect("a paragraph with fragments")
    }
}

impl Flows {
    /// The paragraphs with lines in the fragment tree.
    pub fn painted<'a>(&'a self, tree: &'a FragmentTree) -> impl Iterator<Item = FlowId> + 'a {
        self.flows
            .iter()
            .map(|(id, _)| id as FlowId)
            .filter(|&id| self.shown(id, tree).is_some())
    }

    pub fn get(&self, id: FlowId) -> Option<&Flow> {
        self.flows.get(id.into())
    }

    /// A paragraph that has lines in the fragment tree.
    pub fn shown(&self, id: FlowId, tree: &FragmentTree) -> Option<&Flow> {
        self.get(id).filter(|flow| {
            flow.lines
                .first()
                .is_some_and(|line| tree.nodes.contains_key(line))
        })
    }

    pub fn of_line(&self, line: FragmentId) -> Option<FlowId> {
        self.lines.get(line.0).copied()
    }

    /// The paragraphs that hold the text of a node.
    pub fn of_text(&self, node: NodeId) -> impl Iterator<Item = FlowId> + '_ {
        self.runs(node)
            .chunk_by(|a, b| a.0 == b.0)
            .map(|runs| runs[0].0)
    }

    /// Starts to follow the paragraphs that come, go or move, or stops.
    pub fn follow(&mut self, follow: bool) {
        self.touched = follow.then(BTreeSet::new);
    }

    /// The paragraphs that came, went or moved since the last call.
    pub fn take_touched(&mut self) -> BTreeSet<FlowId> {
        self.touched
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    fn touch(&mut self, id: FlowId) {
        self.movement = None;
        if let Some(touched) = &mut self.touched {
            touched.insert(id);
        }
    }

    pub fn take_changes(&mut self) -> FlowChanges {
        std::mem::take(&mut self.changes)
    }

    /// The paragraph's box in the box tree.
    pub fn inline(&self, id: FlowId) -> Option<crate::Id> {
        Some(self.flows.get(id.into())?.inline)
    }

    /// The boxes that text in a paragraph paints in, with their lines.
    pub fn pieces(
        &self,
        id: FlowId,
        bytes: Range<usize>,
        object: bool,
        height: PieceHeight,
        stops: &mut LineStops,
        push: &mut impl FnMut(FragmentId, Rect),
    ) {
        if let Some(flow) = self.flows.get(id.into()) {
            flow.pieces(bytes, object, height, stops, push);
        }
    }

    /// See [`Flow::selected_breaks`].
    pub fn selected_breaks(
        &self,
        id: FlowId,
        bytes: Range<usize>,
        goes_on: bool,
        stops: &mut LineStops,
        push: &mut impl FnMut(FragmentId, Rect, bool),
    ) {
        if let Some(flow) = self.flows.get(id.into()) {
            flow.selected_breaks(bytes, goes_on, stops, push);
        }
    }

    /// Replaces the paragraph `old`, if any, and returns its id.
    pub fn insert(&mut self, old: Option<FlowId>, flow: Flow) -> FlowId {
        let id = old.unwrap_or_else(|| {
            self.last = self.last.wrapping_add(1);
            self.last
        });
        let same = |old: &Flow| Arc::ptr_eq(&old.sources, &flow.sources);
        if self.get(id).is_some_and(same) {
            // Only its lines are others.
            self.touch(id);
            self.remove_lines(id);
        } else {
            self.remove(id);
            for (node, sources) in flow.sources.nodes() {
                self.texts.entry(node).or_default().push((id, sources));
            }
        }
        for line in &flow.lines {
            self.lines.insert(line.0, id);
        }
        self.flows.insert(id.into(), flow);
        self.changes.removed.remove(&id);
        self.changes.moved.remove(&id);
        self.changes.emitted.insert(id);
        id
    }

    /// Gives a paragraph the layout for another width, in which its text is where
    /// it was.
    pub fn set_layout(&mut self, id: FlowId, layout: Arc<Layout<TextBrush>>) {
        if let Some(flow) = self.flows.get_mut(id.into()) {
            flow.layout = layout;
            self.touch(id);
            self.changes.emitted.insert(id);
        }
    }

    fn remove_lines(&mut self, id: FlowId) {
        let Some(flow) = self.flows.get(id.into()) else {
            return;
        };
        for line in &flow.lines {
            if self.lines.get(line.0) == Some(&id) {
                self.lines.remove(line.0);
            }
        }
    }

    pub fn remove(&mut self, id: FlowId) {
        self.touch(id);
        self.remove_lines(id);
        let Some(flow) = self.flows.remove(id.into()) else {
            return;
        };
        self.changes.emitted.remove(&id);
        self.changes.removed.insert(id);
        for node in flow.texts() {
            if let Some(runs) = self.texts.get_mut(&node) {
                runs.retain(|run| run.0 != id);
                if runs.is_empty() {
                    self.texts.remove(&node);
                }
            }
        }
        shrink_emptied(&mut self.texts);
    }

    /// Forgets the navigation order, which also follows the document's
    /// structure and what in it can be selected.
    pub fn document_changed(&mut self) {
        self.movement = None;
    }

    pub fn set_origin(&mut self, id: FlowId, origin: Point) {
        self.touch(id);
        if let Some(flow) = self.flows.get_mut(id.into()) {
            flow.origin = origin;
            self.changes.moved.insert(id);
        }
    }

    fn runs(&self, node: NodeId) -> &[(FlowId, Range<u32>)] {
        let Some(runs) = self.texts.get(&node) else {
            self.missing.node(node);
            return &[];
        };
        runs
    }

    fn line_flow(&self, line: FragmentId) -> Option<&Flow> {
        self.get(self.of_line(line)?)
    }

    /// Text box pieces that the UTF-16 range of a Text node covers, in
    /// unscrolled document coordinates of the flow's box. A range that
    /// covers no rendered text gives a zero-width caret rect. The first letter
    /// of a text can be in another paragraph than the rest.
    pub fn text_rects(&self, node: NodeId, start: u32, end: u32) -> Vec<(FragmentId, Rect)> {
        let end = end.max(start);
        let mut rects = Vec::new();
        let mut caret: Option<(u32, &Flow, usize)> = None;
        let runs = self.runs(node);
        let mut first_run = 0;
        while first_run < runs.len() {
            let flow_index = runs[first_run].0;
            let count = runs[first_run..]
                .iter()
                .take_while(|run| run.0 == flow_index)
                .count();
            let flow = &self[flow_index];
            let group = &runs[first_run..first_run + count];
            first_run += count;
            let own = || {
                group
                    .iter()
                    .flat_map(|run| flow.sources.range(run.1.start as usize..run.1.end as usize))
            };
            let (Some(head), Some(tail)) = (own().next(), own().next_back()) else {
                continue;
            };
            let first = own().find(|source| source.range.end_utf16 > start);
            let last = own().rev().find(|source| source.range.start_utf16 < end);
            let start_byte = first.map_or_else(|| flow.end_of(tail), |source| source.byte as usize);
            let end_byte = last.map_or(head.byte as usize, |source| flow.end_of(source));
            if start < end && start_byte < end_byte {
                flow.pieces(
                    start_byte..end_byte,
                    false,
                    PieceHeight::Font,
                    &mut LineStops::default(),
                    &mut |_, rect| {
                        rects.push((flow.fragment, rect));
                    },
                );
            }
            let next = first.map_or(u32::MAX, |source| source.range.start_utf16);
            if caret
                .as_ref()
                .is_none_or(|&(other, ..)| next < other || other == u32::MAX)
            {
                caret = Some((next, flow, start_byte));
            }
        }
        if let Some((next, flow, byte)) = caret.filter(|_| rects.is_empty()) {
            // A collapsed position attaches to the next character, or to
            // the last one at the end of the node, as Chromium places it.
            let rect = flow.caret(byte, next == u32::MAX);
            rects.extend(rect.map(|rect| (flow.fragment, rect)));
        }
        rects
    }

    /// The zero-width box of a line break, at the end of the text before it.
    ///
    /// `strut` is the ascent and descent of the font that the break is in.
    pub fn break_rect(&self, node: NodeId, strut: [f32; 2]) -> Option<(FragmentId, Rect)> {
        let (flow, sources) = self.runs(node).first()?;
        let flow = &self[*flow];
        let byte = flow.sources.get(sources.start as usize)?.byte as usize;
        let mut rect = flow.caret(byte, false)?;
        let line = flow
            .painted_lines()
            .find(|line| line.text_range().contains(&byte))?;
        // Beside boxes only, its place has the height of the line.
        let [ascent, descent] = strut;
        if (rect.size.height - ascent - descent).abs() > 0.01 {
            rect.origin.y = flow.origin.y + line.metrics().baseline - ascent;
            rect.size.height = ascent + descent;
        }
        Some((flow.fragment, rect))
    }

    /// The caret position for a client point that hit testing resolved to
    /// `hit`, following Chromium's `PositionForPoint` on `platform`.
    pub fn caret_at(
        &self,
        geometry: &Geometry<'_>,
        hit: NodeId,
        point: Point,
        platform: movement::EditingPlatform,
    ) -> Option<Caret> {
        Finder {
            geometry,
            flows: self,
            hit,
            point,
            platform,
        }
        .at(hit)
    }

    /// The text right in the element `hit` that is at a client point.
    fn text_at(&self, geometry: &Geometry<'_>, hit: NodeId, point: Point) -> Option<NodeId> {
        let document = geometry.document;
        let children = document.flat_children(hit);
        let texts = children.iter().filter(|&&node| document.is_text(node));
        let mut last = None;
        texts
            .flat_map(|&node| self.of_text(node))
            .filter(|&id| last.replace(id) != Some(id))
            .filter_map(|id| {
                let flow = self.get(id)?;
                let container = geometry.tree.nodes.get(&flow.fragment)?;
                flow.text_at(geometry.content_point(container, point)?)
            })
            .find(|&text| document.flat_parent(text) == Some(hit))
    }
}

/// How high the boxes of highlighted text are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PieceHeight {
    Font,
    /// As high as the line too, as browsers paint a selection.
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopKind {
    Text,
    /// White space hanging at the end of a soft-wrapped line.
    Hanging,
    /// White space that is removed there.
    Removed,
    Newline,
    /// An atomic inline, an inline box edge or generated content.
    Object,
    /// A bidi control or other layout-only character.
    Empty,
}

/// One cluster of a line in visual order, in layout coordinates.
#[derive(Debug)]
struct Stop {
    bytes: Range<usize>,
    x: Range<f32>,
    /// How far down a relative inline box moves it.
    down: f32,
    /// The fragment that paints it, unless that is the line's own.
    inside: Option<FragmentId>,
    rtl: bool,
    style: u16,
    kind: StopKind,
    /// How wide the hyphen is that the line has after it.
    hyphen: Option<f32>,
}

/// The stops of a paragraph's lines, each line worked out when it is first asked
/// for. A paragraph can have many highlighted parts on one line.
#[derive(Default)]
pub(crate) struct LineStops(Vec<Option<(Vec<Stop>, Vertical)>>);

impl LineStops {
    fn of(
        &mut self,
        flow: &Flow,
        index: usize,
        line: &Line<'_, TextBrush>,
    ) -> (&[Stop], &Vertical) {
        if self.0.len() <= index {
            self.0.resize_with(index + 1, || None);
        }
        let (stops, vertical) =
            self.0[index].get_or_insert_with(|| (flow.stops(index, line), Vertical::new(line)));
        (stops, vertical)
    }
}

impl Flow {
    /// The nodes its text is from, each once for a run of its sources.
    pub fn texts(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.sources.nodes().map(|(node, _)| node)
    }

    fn source(&self, byte: usize) -> Option<Source> {
        Some(self.sources.at_byte(byte)?.1)
    }

    fn end_of(&self, source: Source) -> usize {
        let byte = source.byte as usize;
        byte + self.text[byte..].chars().next().map_or(0, char::len_utf8)
    }

    fn painted_lines(&self) -> impl Iterator<Item = Line<'_, TextBrush>> {
        self.layout.lines().take(self.lines.len())
    }

    fn stops(&self, index: usize, line: &Line<'_, TextBrush>) -> Vec<Stop> {
        let metrics = line.metrics();
        let range = line.text_range();
        let hang = if metrics.hanging_advance > 0.0 {
            let bytes = self.text.as_bytes();
            let mut end = range.end;
            while end > range.start && matches!(bytes[end - 1], b' ' | b'\t') {
                end -= 1;
            }
            end
        } else {
            range.end
        };
        let rtl_paragraph = self.layout.is_rtl();
        let mut x = metrics.offset + metrics.inline_min_coord;
        let mut stops = Vec::new();
        for run in line.runs() {
            for cluster in run.visual_clusters() {
                let bytes = cluster.text_range();
                let advance = cluster.advance();
                let kind = if cluster.is_hard_line_break() {
                    StopKind::Newline
                } else if self
                    .source(bytes.start)
                    .is_some_and(|s| s.range.start_utf16 != s.range.end_utf16)
                {
                    if bytes.start >= hang {
                        if self.collapsible.at(bytes.start) {
                            StopKind::Removed
                        } else {
                            StopKind::Hanging
                        }
                    } else {
                        StopKind::Text
                    }
                } else if self.text[bytes.start..].starts_with('\u{fffc}') {
                    StopKind::Object
                } else {
                    StopKind::Empty
                };
                let span = if kind == StopKind::Removed {
                    // Keep the removed space next to the line's content.
                    let edge = if rtl_paragraph { x + advance } else { x };
                    edge..edge
                } else {
                    x..x + advance
                };
                let moved = moved_at(&self.moved, index, bytes.start);
                let by = moved.map_or(Point::default(), |moved| moved.by);
                stops.push(Stop {
                    bytes,
                    x: span.start + by.x..span.end + by.x,
                    down: by.y,
                    inside: moved.map(|moved| moved.fragment),
                    rtl: cluster.is_rtl(),
                    style: cluster.style_index(),
                    kind,
                    hyphen: None,
                });
                x += advance;
            }
            if let Some(hyphen) = run.hyphen_advance() {
                x += hyphen;
                if let Some(last) = stops.last_mut() {
                    last.hyphen = Some(hyphen);
                }
            }
        }
        stops
    }

    /// The text at a point in the space of the fragment that holds the flow.
    fn text_at(&self, point: Point) -> Option<NodeId> {
        let (x, y) = (point.x - self.origin.x, point.y - self.origin.y);
        self.painted_lines().enumerate().find_map(|(index, line)| {
            // Text can be higher than its line, or moved off it.
            let metrics = line.metrics();
            let top = metrics.block_min_coord.min(metrics.content_block_min_coord);
            let bottom = metrics.block_max_coord.max(metrics.content_block_max_coord);
            let moved = self.moved.iter().any(|moved| moved.line == index);
            if !moved && !(top..bottom).contains(&y) {
                return None;
            }
            let vertical = Vertical::new(&line);
            let stops = self.stops(index, &line);
            let stop = stops.iter().find(|stop| {
                let (top, height) = vertical.of(stop);
                matches!(stop.kind, StopKind::Text | StopKind::Hanging)
                    && stop.x.contains(&x)
                    && (top..top + height).contains(&y)
            })?;
            Some(self.source(stop.bytes.start)?.range.node)
        })
    }

    /// The end of each line that a selection of `bytes` goes on after, which
    /// Chromium marks with the width of a space: where it is, as a line down
    /// the whole line, and whether the mark goes to the left. `goes_on` tells
    /// that the selection goes on after the paragraph.
    fn selected_breaks(
        &self,
        bytes: Range<usize>,
        goes_on: bool,
        stops: &mut LineStops,
        push: &mut impl FnMut(FragmentId, Rect, bool),
    ) {
        let last = self.lines.len().saturating_sub(1);
        let rtl = self.layout.is_rtl();
        for (index, (line, &id)) in self.painted_lines().zip(&self.lines).enumerate() {
            let range = line.text_range();
            let is_broken = index != last || self.text[range.clone()].ends_with('\n');
            if range.end <= bytes.start || bytes.end < range.end || !is_broken && !goes_on {
                continue;
            }
            let metrics = line.metrics();
            let start = metrics.inline_min_coord + metrics.offset;
            let (stops, vertical) = stops.of(self, index, &line);
            let mut shown = stops
                .iter()
                .filter(|s| !matches!(s.kind, StopKind::Newline | StopKind::Empty));
            let last = if rtl { shown.next() } else { shown.next_back() };
            let (mut top, mut bottom) = (metrics.block_min_coord, metrics.block_max_coord);
            let mut x = start;
            if let Some(stop) = last {
                x = if rtl {
                    stop.x.start
                } else {
                    stop.x.end + stop.hyphen.unwrap_or(0.0)
                };
                let (text, height) = vertical.of(stop);
                (top, bottom) = (top.min(text), bottom.max(text + height));
            }
            let rect = Rect::new(x, top, 0.0, bottom - top);
            push(id, self.place(rect), rtl);
        }
    }

    fn pieces(
        &self,
        bytes: Range<usize>,
        object: bool,
        height: PieceHeight,
        stops: &mut LineStops,
        push: &mut impl FnMut(FragmentId, Rect),
    ) {
        for (index, (line, &id)) in self.painted_lines().zip(&self.lines).enumerate() {
            let metrics = *line.metrics();
            let mut push = |inside: Option<FragmentId>, mut rect: Rect| {
                if height == PieceHeight::Line && !object {
                    let bottom = rect.max_y().max(metrics.block_max_coord);
                    rect.origin.y = rect.origin.y.min(metrics.block_min_coord);
                    rect.size.height = bottom - rect.origin.y;
                }
                push(inside.unwrap_or(id), self.place(rect));
            };
            let range = line.text_range();
            if range.end <= bytes.start || range.start >= bytes.end {
                continue;
            }
            let (stops, vertical) = stops.of(self, index, &line);
            let mut piece: Option<(Rect, bool, StopKind, Option<FragmentId>)> = None;
            for stop in stops {
                let selected = (matches!(
                    stop.kind,
                    StopKind::Text | StopKind::Hanging | StopKind::Removed
                ) || object && stop.kind == StopKind::Object)
                    && bytes.contains(&stop.bytes.start);
                if !selected {
                    if let Some((rect, _, _, inside)) = piece.take() {
                        push(inside, rect);
                    }
                    continue;
                }
                let (top, height) = vertical.of(stop);
                match &mut piece {
                    // Chromium keeps one text box per style and bidi run, and
                    // a preserved hanging space in a box of its own.
                    Some((rect, rtl, kind, inside))
                        if *rtl == stop.rtl
                            && *inside == stop.inside
                            && rect.origin.y == top
                            && rect.size.height == height
                            && (rect.max_x() - stop.x.start).abs() < 0.01
                            && (*kind == stop.kind
                                || [*kind, stop.kind].contains(&StopKind::Removed)) =>
                    {
                        rect.size.width = stop.x.end - rect.origin.x;
                    }
                    _ => {
                        if let Some((rect, _, _, inside)) = piece.take() {
                            push(inside, rect);
                        }
                        piece = Some((
                            Rect::new(stop.x.start, top, stop.x.end - stop.x.start, height),
                            stop.rtl,
                            stop.kind,
                            stop.inside,
                        ));
                    }
                }
                // The hyphen has a box of its own, which goes with the letter before it.
                if let Some(hyphen) = stop.hyphen
                    && let Some((rect, _, _, inside)) = piece.take()
                {
                    push(inside, rect);
                    push(inside, Rect::new(stop.x.end, top, hyphen, height));
                }
            }
            if let Some((rect, _, _, inside)) = piece {
                push(inside, rect);
            }
        }
    }

    /// The zero-width caret rect at a byte position, attached to the
    /// character after it, or to the one before it when `upstream`.
    fn caret(&self, byte: usize, upstream: bool) -> Option<Rect> {
        for (index, line) in self.painted_lines().enumerate() {
            let range = line.text_range();
            let inside = if upstream {
                range.start < byte && byte <= range.end
            } else {
                range.contains(&byte)
            };
            if !inside {
                continue;
            }
            let Some(stop) = self.stops(index, &line).into_iter().find(|stop| {
                if upstream {
                    stop.bytes.start < byte && byte <= stop.bytes.end
                } else {
                    stop.bytes.contains(&byte)
                }
            }) else {
                continue;
            };
            let (top, height) = Vertical::new(&line).of(&stop);
            let x = if upstream != stop.rtl {
                stop.x.end
            } else {
                stop.x.start
            };
            return Some(self.place(Rect::new(x, top, 0.0, height)));
        }
        // The end of the paragraph has no following character.
        if upstream {
            None
        } else {
            self.caret(byte, true)
        }
    }

    fn place(&self, rect: Rect) -> Rect {
        Rect::new(
            self.origin.x + rect.origin.x,
            self.origin.y + rect.origin.y,
            rect.size.width,
            rect.size.height,
        )
    }

    /// The line boxes' union, unscrolled, in the space of the fragment that
    /// holds the flow.
    fn bounds(&self) -> Rect {
        let mut bounds: Option<Rect> = None;
        for line in self.painted_lines() {
            let metrics = line.metrics();
            let rect = self.place(Rect::new(
                metrics.inline_min_coord,
                metrics.block_min_coord,
                metrics.inline_max_coord - metrics.inline_min_coord,
                metrics.block_max_coord - metrics.block_min_coord,
            ));
            bounds = Some(bounds.map_or(rect, |bounds| union(bounds, rect)));
        }
        bounds.unwrap_or(Rect::new(self.origin.x, self.origin.y, 0.0, 0.0))
    }

    fn before(&self, document: &Document, bytes: &Range<usize>) -> Option<Caret> {
        let index = self.sources.at_or_after(bytes.start);
        let source = self
            .sources
            .get(index)
            .filter(|source| (source.byte as usize) < bytes.end)?;
        position(document, source, false)
    }

    fn after(&self, document: &Document, bytes: &Range<usize>) -> Option<Caret> {
        let last = self.sources.at_or_after(bytes.end).checked_sub(1)?;
        let source = self
            .sources
            .get(last)
            .filter(|source| source.byte as usize >= bytes.start)?;
        position(document, source, true)
    }
}

/// The text box (ascent and descent of the span's primary font) for each
/// style on a line, as Chromium sizes text fragments.
struct Vertical {
    styles: Vec<(u16, f32, f32)>,
    fallback: (f32, f32),
}

impl Vertical {
    fn new(line: &Line<'_, TextBrush>) -> Self {
        let metrics = line.metrics();
        let styles = line
            .items()
            .filter_map(|item| match item {
                PositionedLayoutItem::GlyphRun(run) => {
                    let span = run.span_metrics();
                    Some((
                        run.style_index(),
                        run.baseline() - span.ascent,
                        span.ascent + span.descent,
                    ))
                }
                PositionedLayoutItem::InlineBox(_) => None,
            })
            .collect();
        Self {
            styles,
            fallback: (
                metrics.content_block_min_coord,
                metrics.content_block_max_coord - metrics.content_block_min_coord,
            ),
        }
    }

    fn of(&self, stop: &Stop) -> (f32, f32) {
        let (top, height) = self
            .styles
            .iter()
            .find(|entry| entry.0 == stop.style)
            .map_or(self.fallback, |entry| (entry.1, entry.2));
        (top + stop.down, height)
    }
}

fn position(document: &Document, source: Source, after: bool) -> Option<Caret> {
    let range = source.range;
    if document.is_text(range.node) {
        Some((
            range.node,
            if after {
                range.end_utf16
            } else {
                range.start_utf16
            },
        ))
    } else {
        // A <br> is a position in its parent.
        beside(document, range.node, after)
    }
}

fn beside(document: &Document, node: NodeId, after: bool) -> Option<Caret> {
    let Some(parent) = document.parent(node) else {
        return Some((node, 0));
    };
    let index = document
        .children(parent)?
        .iter()
        .position(|&child| child == node)?;
    Some((parent, index as u32 + u32::from(after)))
}

/// Form controls render a value from their UA shadow tree, so a position in
/// them is the position before the control, as Chromium adjusts it.
fn is_control(document: &Document, node: NodeId) -> bool {
    matches!(
        document.html_element(node),
        Some("input" | "textarea" | "select")
    )
}

pub(crate) fn union(a: Rect, b: Rect) -> Rect {
    let x = a.origin.x.min(b.origin.x);
    let y = a.origin.y.min(b.origin.y);
    Rect::new(
        x,
        y,
        a.max_x().max(b.max_x()) - x,
        a.max_y().max(b.max_y()) - y,
    )
}

pub(crate) fn distance(rect: Rect, point: Point) -> f32 {
    let dx = (rect.origin.x - point.x)
        .max(point.x - rect.max_x())
        .max(0.0);
    let dy = (rect.origin.y - point.y)
        .max(point.y - rect.max_y())
        .max(0.0);
    dx.hypot(dy)
}

#[derive(Clone, Copy)]
enum Candidate<'a> {
    Flow(&'a Flow),
    Box(&'a Fragment),
}

impl Candidate<'_> {
    fn floats(self) -> bool {
        matches!(self, Self::Box(child) if child.style.stacking.floating)
    }
}

/// A meaningful caret target on a line: text, or an atomic inline.
struct Target<'a> {
    bytes: Range<usize>,
    x: Range<f32>,
    rtl: bool,
    atomic: Option<&'a Fragment>,
}

struct Finder<'a, 'g> {
    geometry: &'a Geometry<'g>,
    flows: &'a Flows,
    /// What hit testing found at the point.
    hit: NodeId,
    point: Point,
    platform: movement::EditingPlatform,
}

impl<'a> Finder<'a, '_> {
    fn document(&self) -> &'a Document {
        self.geometry.document
    }

    fn at(&self, hit: NodeId) -> Option<Caret> {
        let document = self.document();
        if hit == document.root() {
            return self.in_box(self.geometry.viewport());
        }
        let fragment = self
            .geometry
            .boxes(hit)
            .find(|fragment| self.contains(fragment))
            .or_else(|| self.geometry.boxes(hit).next());
        if let Some(fragment) = fragment {
            // A decorated inline element: the paragraph its line belongs to.
            if fragment.kind == FragmentKind::Box
                && fragment.style.stacking.display == DisplayKind::Inline
                && let Some(flow) = self
                    .geometry
                    .ancestors(fragment)
                    .find(|around| around.kind == FragmentKind::Line)
                    .and_then(|line| self.flows.line_flow(line.id))
            {
                return self.in_flow(flow);
            }
            return self.in_box(fragment);
        }
        // An inline element without a box of its own: the nearest paragraph
        // that holds its text.
        let mut nearest: Option<(f32, &Flow)> = None;
        let mut pending = vec![hit];
        while let Some(node) = pending.pop() {
            if document.is_text(node) {
                for run in self.flows.runs(node) {
                    let flow = &self.flows[run.0];
                    let Some(distance) = self.flow_distance(flow) else {
                        continue;
                    };
                    if nearest.is_none_or(|(best, _)| distance < best) {
                        nearest = Some((distance, flow));
                    }
                }
            } else {
                pending.extend(document.flat_children(node).iter().rev());
            }
        }
        match nearest {
            Some((_, flow)) => self.in_flow(flow),
            None => self.at(document.parent(hit)?),
        }
    }

    fn contains(&self, fragment: &Fragment) -> bool {
        self.geometry
            .document_point(fragment, self.point)
            .is_some_and(|point| fragment.border_box.contains(point))
    }

    fn flow_distance(&self, flow: &Flow) -> Option<f32> {
        let container = self.geometry.tree.nodes.get(&flow.fragment)?;
        Some(distance(
            flow.bounds(),
            self.geometry.content_point(container, self.point)?,
        ))
    }

    fn in_box(&self, fragment: &'a Fragment) -> Option<Caret> {
        let document = self.document();
        if fragment.kind.is_replaced() || is_control(document, fragment.owner) {
            return self.around(fragment);
        }
        let point = self.geometry.content_point(fragment, self.point)?;
        // The children of groups count as the fragment's own, placed by
        // their groups' origins.
        let mut candidates: Vec<(Candidate<'a>, Point)> = Vec::new();
        // The last group without what is in it, which ends above the point, and
        // how many candidates come before it.
        let mut passed = None;
        let mut pending: Vec<_> = fragment
            .children
            .iter()
            .rev()
            .map(|&id| (id, Point::default()))
            .collect();
        while let Some((id, at)) = pending.pop() {
            let child = &self.geometry.tree.nodes[&id];
            match child.kind {
                FragmentKind::Group => {
                    let inner = at.offset(child.border_box.origin);
                    if matches!(child.content, FragmentContent::Late) {
                        let end = child.ink_overflow().map(|ink| inner.y + ink.max_y());
                        if end.is_none_or(|end| point.y < end) {
                            self.geometry.index.missing.group(id);
                            return None;
                        }
                        passed = Some((id, candidates.len()));
                    }
                    pending.extend(child.children.iter().rev().map(|&id| (id, inner)));
                }
                FragmentKind::Line => {
                    if let Some(flow) = self.flows.line_flow(id)
                        && !matches!(candidates.last(), Some((Candidate::Flow(last), _)) if std::ptr::eq(*last, flow))
                    {
                        candidates.push((Candidate::Flow(flow), at));
                    }
                }
                FragmentKind::Box | FragmentKind::Replaced | FragmentKind::EmbeddedDocument
                    if !matches!(
                        child.style.stacking.position,
                        PositionKind::Absolute | PositionKind::Fixed
                    ) =>
                {
                    candidates.push((Candidate::Box(child), at));
                }
                _ => {}
            }
        }
        let Some(&last) = candidates.last() else {
            if let Some((group, _)) = passed {
                self.geometry.index.missing.group(group);
            }
            return Some((fragment.owner, 0));
        };
        let bounds = |&(candidate, at): &(Candidate<'_>, Point)| {
            let rect = match candidate {
                Candidate::Flow(flow) => flow.bounds(),
                Candidate::Box(child) => child.border_box,
            };
            Rect {
                origin: at.offset(rect.origin),
                ..rect
            }
        };
        let is_in_flow = |candidate: &(Candidate<'_>, Point)| {
            !candidate.0.floats() && bounds(candidate).size.height > 0.0
        };
        if let Some((group, before)) = passed
            && !candidates[before..].iter().any(is_in_flow)
        {
            self.geometry.index.missing.group(group);
            return None;
        }
        let mut in_flow = candidates.iter().copied().filter(is_in_flow).peekable();
        let chosen = if in_flow.peek().is_none()
            || matches!(
                fragment.style.stacking.display,
                DisplayKind::Flex
                    | DisplayKind::InlineFlex
                    | DisplayKind::Grid
                    | DisplayKind::InlineGrid
                    | DisplayKind::Table
            ) {
            candidates
                .iter()
                .copied()
                .min_by(|a, b| distance(bounds(a), point).total_cmp(&distance(bounds(b), point)))
                .unwrap_or(last)
        } else {
            // Block flow takes the first child that ends below the point, and
            // passes over floats and empty boxes.
            let mut lowest = last;
            in_flow
                .find(|candidate| {
                    lowest = *candidate;
                    point.y < bounds(candidate).max_y()
                })
                .unwrap_or(lowest)
        };
        match chosen.0 {
            Candidate::Flow(flow) => self.in_flow(flow),
            Candidate::Box(child) => self.in_box(child),
        }
    }

    /// Before a replaced element, or after it past its middle.
    fn around(&self, fragment: &Fragment) -> Option<Caret> {
        let after = fragment.kind.is_replaced()
            && self
                .geometry
                .document_point(fragment, self.point)
                .is_some_and(|point| {
                    point.x >= fragment.border_box.origin.x + fragment.border_box.size.width / 2.0
                });
        beside(self.document(), fragment.owner, after)
    }

    /// Whether the hit is in the element of a fragment.
    fn hits(&self, fragment: &Fragment) -> bool {
        let document = self.document();
        std::iter::successors(Some(self.hit), |&node| document.flat_parent(node))
            .any(|node| node == fragment.owner)
    }

    fn in_flow(&self, flow: &'a Flow) -> Option<Caret> {
        let container = self.geometry.tree.nodes.get(&flow.fragment)?;
        let point = self.geometry.content_point(container, self.point)?;
        let x = point.x - flow.origin.x;
        let y = point.y - flow.origin.y;
        // Displaced text is where it is painted, and not on its line. A hit
        // outside the box around the paragraph does not reach it there.
        let within = !flow.moved.is_empty() && self.hits(container);
        for moved in flow.moved.chunk_by(|a, b| a.line == b.line) {
            if !within {
                break;
            }
            let index = moved[0].line;
            let line = flow.layout.get(index)?;
            let vertical = Vertical::new(&line);
            let hit = flow.stops(index, &line).into_iter().find(|stop| {
                let (top, height) = vertical.of(stop);
                stop.inside.is_some() && stop.x.contains(&x) && (top..top + height).contains(&y)
            });
            if let Some(hit) = hit
                && let [target] = &self.targets(flow, index, &[hit])[..]
            {
                return self.on_target(flow, target, x);
            }
        }
        let mut before = None;
        let mut after = None;
        for (index, line) in flow.painted_lines().enumerate() {
            let metrics = line.metrics();
            if y < metrics.block_min_coord {
                after.get_or_insert(index);
                continue;
            }
            // A point on the bottom edge belongs to the next line.
            if y >= metrics.block_max_coord {
                before = Some(index);
                continue;
            }
            if let Some(caret) = self.in_line(flow, index, &line, x) {
                return Some(caret);
            }
        }
        let (index, end) = match before {
            Some(index) => (index, true),
            None => (after?, false),
        };
        // Past the top or bottom, Linux and macOS go to the line boundary,
        // while Windows keeps the horizontal position.
        if self.platform == movement::EditingPlatform::Windows {
            return self.in_line(flow, index, &flow.layout.get(index)?, x);
        }
        self.line_edge(flow, index, end)
    }

    fn targets(&self, flow: &'a Flow, index: usize, stops: &[Stop]) -> Vec<Target<'a>> {
        let line = flow
            .lines
            .get(index)
            .and_then(|id| self.geometry.tree.nodes.get(id));
        stops
            .iter()
            .filter_map(|stop| {
                let atomic = match stop.kind {
                    StopKind::Text | StopKind::Hanging => None,
                    StopKind::Object => Some(self.atomic(flow, line?, stop)?),
                    _ => return None,
                };
                Some(Target {
                    bytes: stop.bytes.clone(),
                    x: stop.x.clone(),
                    rtl: stop.rtl,
                    atomic,
                })
            })
            .collect()
    }

    /// The atomic inline box an object character stands for. Inline box
    /// edges and generated content have none, so they act as gaps.
    fn atomic(&self, flow: &Flow, line: &'a Fragment, stop: &Stop) -> Option<&'a Fragment> {
        let start = flow.origin.x + stop.x.start;
        let end = flow.origin.x + stop.x.end;
        let nodes = &self.geometry.tree.nodes;
        let mut pending: Vec<_> = line.children.iter().rev().collect();
        std::iter::from_fn(|| {
            let child = nodes.get(pending.pop()?)?;
            if child.kind == FragmentKind::Box
                && child.style.stacking.display == DisplayKind::Inline
            {
                pending.extend(child.children.iter().rev());
            }
            Some(child)
        })
        .find(|child| {
            let atomic = child.kind.is_replaced()
                || (child.kind == FragmentKind::Box
                    && child.style.stacking.display != DisplayKind::Inline);
            let center = child.border_box.origin.x + child.border_box.size.width / 2.0;
            atomic && start <= center && center <= end
        })
    }

    fn in_line(
        &self,
        flow: &'a Flow,
        index: usize,
        line: &Line<'_, TextBrush>,
        x: f32,
    ) -> Option<Caret> {
        let stops = flow.stops(index, line);
        let targets = self.targets(flow, index, &stops);
        if targets.is_empty() {
            return self.line_edge(flow, index, false);
        }
        if let Some(target) = targets
            .iter()
            .find(|target| target.x.start <= x && x < target.x.end)
        {
            return self.on_target(flow, target, x);
        }
        let rtl = flow.layout.is_rtl();
        if targets.iter().all(|target| x < target.x.start) {
            return self.line_edge(flow, index, rtl);
        }
        if targets.iter().all(|target| x >= target.x.end) {
            return self.line_edge(flow, index, !rtl);
        }
        // Between targets the caret goes to the next one in line direction.
        if rtl {
            let target = targets.iter().rev().find(|target| target.x.end <= x)?;
            self.edge(flow, target, false)
        } else {
            let target = targets.iter().find(|target| target.x.start >= x)?;
            self.edge(flow, target, true)
        }
    }

    fn on_target(&self, flow: &'a Flow, target: &Target<'a>, x: f32) -> Option<Caret> {
        match target.atomic {
            Some(fragment) => self.in_box(fragment),
            None => self.edge(flow, target, x < (target.x.start + target.x.end) / 2.0),
        }
    }

    /// The position at a target's visual left or right edge.
    fn edge(&self, flow: &Flow, target: &Target<'_>, left: bool) -> Option<Caret> {
        let after = left == target.rtl;
        match target.atomic {
            Some(fragment) => beside(self.document(), fragment.owner, after),
            None if after => flow.after(self.document(), &target.bytes),
            None => flow.before(self.document(), &target.bytes),
        }
    }

    /// The logical start or end of a line. The end excludes a forced break
    /// and a removed hanging space.
    fn line_edge(&self, flow: &'a Flow, index: usize, end: bool) -> Option<Caret> {
        let line = flow.layout.get(index)?;
        let stops = flow.stops(index, &line);
        let targets = self.targets(flow, index, &stops);
        let target = if end {
            targets.iter().max_by_key(|target| target.bytes.start)
        } else {
            targets.iter().min_by_key(|target| target.bytes.start)
        };
        let document = self.document();
        match target {
            Some(target) => match target.atomic {
                Some(fragment) => beside(document, fragment.owner, end),
                None if end => flow.after(document, &target.bytes),
                None => flow.before(document, &target.bytes),
            },
            // An empty line holds only its forced break.
            None => {
                let newline = stops.iter().find(|stop| stop.kind == StopKind::Newline)?;
                flow.before(document, &newline.bytes)
            }
        }
    }
}
