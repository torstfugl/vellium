// SPDX-License-Identifier: MIT
//! Project document boundary points onto the shaped paragraphs of this layout.
use std::{cmp::Ordering, collections::BTreeSet, ops::Range};

use vellium_mirror::Document;
use vellium_types::{NodeId, Rect, fragment::FragmentId};

use super::{Caret, Flow, FlowId, Flows, LineStops, selectability};
use crate::LayoutEngine;

pub use vellium_types::engine::Affinity;

/// One contiguous piece of rendered paragraph text, in document order.
/// Rectangles are in the unscrolled content coordinates of the flow fragment.
#[derive(Debug)]
pub struct SelectionSpan<'a> {
    pub node: NodeId,
    pub fragment: FragmentId,
    pub bytes: Range<usize>,
    pub text: &'a str,
    pub(crate) paragraph: FlowId,
    flow: &'a Flow,
    object: bool,
}

impl SelectionSpan<'_> {
    /// Materialize visual pieces only for paint; plain-text copy needs none.
    pub fn rects(&self) -> Vec<Rect> {
        let mut rects = Vec::new();
        self.pieces(&mut |_, rect| rects.push(rect));
        rects
    }
    /// The paragraph's box.
    pub(crate) fn inline(&self) -> crate::Id {
        self.flow.inline
    }

    pub(crate) fn is_object(&self) -> bool {
        self.object
    }

    pub(crate) fn pieces(&self, push: &mut impl FnMut(FragmentId, Rect)) {
        let bytes = self.bytes.clone();
        let stops = &mut LineStops::default();
        self.flow
            .pieces(bytes, self.object, super::PieceHeight::Font, stops, push);
    }
}

/// The two ends of a selection, and whether both are in editable content.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SelectionRange {
    pub anchor: Caret,
    pub focus: Caret,
    editing: bool,
}

impl SelectionRange {
    pub fn new(document: &Document, anchor: Caret, focus: Caret) -> Self {
        Self {
            anchor,
            focus,
            editing: selectability::editable_range(document, anchor, focus),
        }
    }
}

/// The document or the shadow root that a node is in.
pub(super) fn tree_root(document: &Document, node: NodeId) -> NodeId {
    std::iter::successors(Some(node), |&node| document.parent(node))
        .last()
        .unwrap_or(node)
}

/// The tree an endpoint is in, the child slots on the path to it, and its
/// offset. Lexicographic order puts (parent, i) immediately before child i,
/// and nothing in one tree between two points of another.
pub(super) fn path(document: &Document, (mut node, offset): Caret) -> Option<Vec<u32>> {
    let len = document
        .text(node)
        .map(<[_]>::len)
        .or_else(|| document.children(node).map(<[_]>::len))?;
    if offset as usize > len {
        return None;
    }
    let mut slots = vec![offset];
    while let Some(parent) = document.parent(node) {
        let slot = document
            .children(parent)?
            .iter()
            .position(|child| *child == node)?;
        slots.push(slot as u32);
        node = parent;
    }
    if node != document.root() {
        document.shadow_host(node)?;
    }
    slots.push(node.slot());
    slots.reverse();
    Some(slots)
}

/// Visit only the subtree between the two boundaries. Child indices include
/// comments and invisible elements even when those nodes supply no glyphs.
pub(super) fn visit_range(
    document: &Document,
    anchor: Caret,
    focus: Caret,
    mut visit: impl FnMut(NodeId, Range<u32>),
) {
    let (Some(mut lo), Some(mut hi)) = (path(document, anchor), path(document, focus)) else {
        return;
    };
    match lo.cmp(&hi) {
        Ordering::Greater => std::mem::swap(&mut lo, &mut hi),
        Ordering::Equal => return,
        Ordering::Less => {}
    }
    if lo[0] != hi[0] {
        return;
    }
    let mut pending = vec![(tree_root(document, anchor.0), &lo[1..], &hi[1..])];
    while let Some((node, start, end)) = pending.pop() {
        if document.is_text(node) || document.children(node).is_some_and(|c| c.is_empty()) {
            let len = document.text(node).map_or(0, |value| value.len() as u32);
            visit(
                node,
                start.first().copied().unwrap_or(0)..end.first().copied().unwrap_or(len),
            );
            continue;
        }
        let children = document.children(node).unwrap_or_default();
        let first = start.first().map_or(0, |&i| i as usize);
        let limit = end
            .first()
            .map_or(children.len(), |&i| i as usize + usize::from(end.len() > 1));
        for index in (first..limit).rev() {
            let from = if index == first && start.len() > 1 {
                &start[1..]
            } else {
                &[]
            };
            let to = if index + 1 == limit && end.len() > 1 {
                &end[1..]
            } else {
                &[]
            };
            pending.push((children[index], from, to));
        }
    }
}

/// The part of a leaf between two paths, as `visit_range` finds it.
fn covered(document: &Document, node: NodeId, lo: &[u32], hi: &[u32]) -> Option<Range<u32>> {
    let text = document.text(node);
    if text.is_none() && document.children(node).is_none_or(|c| !c.is_empty()) {
        return None;
    }
    let mut own = path(document, (node, 0))?;
    own.pop();
    let inside =
        |end: &[u32]| (end.len() > own.len() && end.starts_with(&own)).then(|| end[own.len()]);
    let start = match inside(lo) {
        Some(offset) => offset,
        None if lo <= own.as_slice() => 0,
        None => return None,
    };
    let end = match inside(hi) {
        Some(offset) => offset,
        None if hi > own.as_slice() => text.map_or(0, |text| text.len() as u32),
        None => return None,
    };
    Some(start..end)
}

impl Flows {
    pub(crate) fn selection_spans(
        &self,
        document: &Document,
        anchor: Caret,
        focus: Caret,
    ) -> Vec<SelectionSpan<'_>> {
        let range = SelectionRange::new(document, anchor, focus);
        self.range_spans(document, anchor, focus, |node| {
            selectability::selectable(document, node, range.editing)
        })
    }

    /// The paragraphs that hold everything only one of two selections
    /// covers. `None` when that is not known from their ends, or when they
    /// are so many that one walk over the whole selection is cheaper than
    /// finding where each is in the document.
    pub(crate) fn paragraphs_between(
        &self,
        document: &Document,
        old: SelectionRange,
        new: SelectionRange,
    ) -> Option<BTreeSet<FlowId>> {
        const MAX: usize = 64;
        let mut paragraphs = BTreeSet::new();
        if old.editing != new.editing {
            return None;
        }
        for (from, to) in [(old.anchor, new.anchor), (old.focus, new.focus)] {
            path(document, from)?;
            path(document, to)?;
            let spans = self.range_spans(document, from, to, |_| true);
            paragraphs.extend(spans.iter().map(|span| span.paragraph));
        }
        (paragraphs.len() <= MAX).then_some(paragraphs)
    }

    /// The paragraph that a selection ends in, or the last one before its end.
    pub(crate) fn last_paragraph(
        &self,
        document: &Document,
        range: SelectionRange,
    ) -> Option<FlowId> {
        let (anchor, focus) = (range.anchor, range.focus);
        let is_backward = path(document, anchor)? > path(document, focus)?;
        let (mut node, offset) = if is_backward { anchor } else { focus };
        let mut index = offset as usize;
        if document.is_text(node) {
            let mut runs = self.runs(node).iter().filter(|(id, run)| {
                let first = self[*id].sources.get(run.start as usize);
                first.is_some_and(|source| source.range.start_utf16 <= offset)
            });
            if let Some(&(id, _)) = runs.next_back() {
                return Some(id);
            }
            index = 0;
        } else if index == 0 {
            // It is where the text in the element starts.
            let children = document.children(node)?.iter().rev().copied();
            if let Some(id) = self.outer_paragraph(document, children.collect(), false) {
                return Some(id);
            }
        }
        loop {
            let before = document.children(node).and_then(|all| all.get(..index));
            let before = before.unwrap_or_default().to_vec();
            if let Some(id) = self.outer_paragraph(document, before, true) {
                return Some(id);
            }
            let parent = document.parent(node)?;
            let siblings = document.children(parent)?;
            index = siblings.iter().position(|&child| child == node)?;
            node = parent;
        }
    }

    /// The paragraph of the first or last text in some nodes, of which the
    /// first or last is at the end of the list.
    fn outer_paragraph(
        &self,
        document: &Document,
        mut pending: Vec<NodeId>,
        is_last: bool,
    ) -> Option<FlowId> {
        while let Some(node) = pending.pop() {
            let runs = self.runs(node);
            let found = if is_last { runs.last() } else { runs.first() };
            if let Some(&(id, _)) = found {
                return Some(id);
            }
            let children = document.children(node).unwrap_or_default().iter().copied();
            if is_last {
                pending.extend(children);
            } else {
                pending.extend(children.rev());
            }
        }
        None
    }

    /// The spans of a selection that are in the given paragraphs.
    pub(crate) fn selection_spans_in(
        &self,
        document: &Document,
        range: SelectionRange,
        paragraphs: &BTreeSet<FlowId>,
    ) -> Vec<SelectionSpan<'_>> {
        let mut spans = Vec::new();
        let (Some(mut lo), Some(mut hi)) =
            (path(document, range.anchor), path(document, range.focus))
        else {
            return spans;
        };
        if lo > hi {
            std::mem::swap(&mut lo, &mut hi);
        }
        let nodes: BTreeSet<_> = paragraphs
            .iter()
            .filter_map(|id| self.get(*id))
            .flat_map(Flow::texts)
            .collect();
        for node in nodes {
            if let Some(covered) = covered(document, node, &lo, &hi)
                && selectability::selectable(document, node, range.editing)
            {
                self.append_spans(node, covered, !document.is_text(node), &mut spans);
            }
        }
        spans.retain(|span| paragraphs.contains(&span.paragraph));
        spans
    }

    /// The text between two positions in the nodes that `include` accepts.
    pub(crate) fn range_spans(
        &self,
        document: &Document,
        anchor: Caret,
        focus: Caret,
        include: impl Fn(NodeId) -> bool,
    ) -> Vec<SelectionSpan<'_>> {
        let mut spans = Vec::new();
        visit_range(document, anchor, focus, |node, range| {
            if include(node) {
                self.append_spans(node, range, !document.is_text(node), &mut spans);
            }
        });
        spans
    }

    pub(super) fn append_spans<'a>(
        &'a self,
        node: NodeId,
        range: Range<u32>,
        whole_element: bool,
        out: &mut Vec<SelectionSpan<'a>>,
    ) {
        for (id, run) in self.runs(node) {
            let flow = &self[*id];
            let sources = &flow.sources;
            let run = run.start as usize..run.end as usize;
            let first = sources.partition(run.clone(), |s| {
                !whole_element && s.range.end_utf16 <= range.start
            });
            let last = sources.partition(run, |s| whole_element || s.range.start_utf16 < range.end);
            if first >= last || (!whole_element && range.is_empty()) {
                continue;
            }
            // Layout-only markers can interrupt a run of the same source node.
            let mut start = sources.get(first).map_or(0, |source| source.byte as usize);
            let mut end = start;
            for source in sources.range(first..last) {
                if source.byte as usize != end {
                    out.push(flow.selection_span(*id, node, start..end));
                    start = source.byte as usize;
                }
                end = flow.end_of(source);
            }
            out.push(flow.selection_span(*id, node, start..end));
        }
    }

    /// Whether nothing in the node's paragraph follows its text.
    pub(super) fn ends_paragraph(&self, node: NodeId) -> bool {
        self.runs(node)
            .last()
            .is_some_and(|(flow, run)| run.end as usize == self[*flow].sources.len())
    }

    fn leaf_caret(
        &self,
        node: NodeId,
        offset: u32,
        edges: usize,
        upstream: bool,
    ) -> Option<(FragmentId, Rect)> {
        let runs = self.runs(node);
        let mut iter = runs.iter();
        while let Some((index, run)) = if upstream {
            iter.next_back()
        } else {
            iter.next()
        } {
            let flow = &self[*index];
            let sources = &flow.sources;
            let run = run.start as usize..run.end as usize;
            let source = if upstream {
                let end = sources.partition(run.clone(), |s| s.range.start_utf16 < offset);
                end.checked_sub(1)
            } else {
                Some(sources.partition(run.clone(), |s| s.range.end_utf16 <= offset))
            };
            let source = source
                .filter(|i| run.contains(i))
                .and_then(|i| sources.get(i));
            let byte = match source {
                Some(source) if upstream => Some(flow.end_of(source)),
                Some(source) => Some(source.byte as usize),
                // Where the line wraps after the node, the caret is on the next line.
                None if !upstream => sources
                    .get(run.end - 1)
                    .map(|last| flow.end_of(last))
                    .filter(|&end| {
                        end < flow.text.len()
                            && !flow.text[..end].ends_with('\n')
                            && flow.caret(end, false).map(|caret| caret.origin.y)
                                != flow.caret(end, true).map(|caret| caret.origin.y)
                    }),
                None => None,
            };
            if let Some(rect) =
                byte.and_then(|byte| flow.caret(flow.past_edges(byte, edges, upstream), upstream))
            {
                return Some((flow.fragment, rect));
            }
        }
        None
    }
}

impl Flow {
    /// Step from text over up to `edges` padded or bordered inline edges.
    fn past_edges(&self, byte: usize, edges: usize, upstream: bool) -> usize {
        const EDGE: char = '\u{fffc}';
        // In text of both directions an edge has a mark on both sides.
        const MARKS: [char; 2] = ['\u{200e}', '\u{200f}'];
        let (before, after) = self.text.split_at(byte);
        let mut rest = if upstream { after } else { before };
        for _ in 0..edges {
            let past = if upstream {
                let next = rest.strip_prefix(MARKS).unwrap_or(rest);
                next.strip_prefix(EDGE)
                    .map(|next| next.strip_prefix(MARKS).unwrap_or(next))
            } else {
                let next = rest.strip_suffix(MARKS).unwrap_or(rest);
                next.strip_suffix(EDGE)
                    .map(|next| next.strip_suffix(MARKS).unwrap_or(next))
            };
            rest = past.unwrap_or(rest);
        }
        if upstream {
            self.text.len() - rest.len()
        } else {
            rest.len()
        }
    }

    fn selection_span(
        &self,
        paragraph: FlowId,
        node: NodeId,
        bytes: Range<usize>,
    ) -> SelectionSpan<'_> {
        let text = &self.text[bytes.clone()];
        let object = self
            .source(bytes.start)
            .is_some_and(|s| s.range.start_utf16 == s.range.end_utf16)
            && text == "\u{fffc}";
        SelectionSpan {
            node,
            fragment: self.fragment,
            text: if object { "" } else { text },
            bytes,
            paragraph,
            flow: self,
            object,
        }
    }
}

impl LayoutEngine {
    /// Resolve an expanded range on the current layout, preserving hard breaks
    /// and visual pieces of mixed-direction or wrapped text.
    pub fn selection_spans(
        &self,
        document: &Document,
        anchor: (NodeId, u32),
        focus: (NodeId, u32),
    ) -> Vec<SelectionSpan<'_>> {
        self.out.flows.selection_spans(document, anchor, focus)
    }

    /// A collapsed position beside rendered text. Empty boxes and replaced
    /// elements have box geometry, so their caret is resolved by the caller.
    pub fn inline_caret(
        &self,
        document: &Document,
        point: (NodeId, u32),
        affinity: Affinity,
    ) -> Option<(FragmentId, Rect)> {
        self.out.flows.inline_caret(document, point, affinity)
    }
}

impl Flows {
    pub(crate) fn inline_caret(
        &self,
        document: &Document,
        point: Caret,
        affinity: Affinity,
    ) -> Option<(FragmentId, Rect)> {
        path(document, point)?;
        let (node, offset) = point;
        let upstream = affinity == Affinity::Upstream;
        for before in [upstream, !upstream] {
            if document.is_text(node) {
                if let Some(caret) = self.leaf_caret(node, offset, 0, before) {
                    return Some(caret);
                }
                continue;
            }
            let children = document.children(node)?;
            let mut pending: Vec<_> = if before {
                children[..offset as usize].to_vec()
            } else {
                children[offset as usize..].iter().rev().copied().collect()
            };
            while let Some(leaf) = pending.pop() {
                // The caret stays outside the padding of the elements it is
                // beside, where Chromium draws it.
                let edges = std::iter::successors(document.parent(leaf), |&up| document.parent(up))
                    .take_while(|&up| up != node)
                    .filter_map(|up| document.computed_style(up))
                    .filter(|css| crate::paint::has_inline_box(css))
                    .count();
                if document.is_text(leaf) {
                    if let Some(caret) =
                        self.leaf_caret(leaf, if before { u32::MAX } else { 0 }, edges, before)
                    {
                        return Some(caret);
                    }
                } else if !self.runs(leaf).is_empty() {
                    let (flow, run) = self.runs(leaf).first()?;
                    let flow = &self[*flow];
                    let source = flow.sources.get(run.start as usize)?;
                    let byte = if before {
                        flow.end_of(source)
                    } else {
                        source.byte as usize
                    };
                    let byte = flow.past_edges(byte, edges, before);
                    return flow.caret(byte, before).map(|rect| (flow.fragment, rect));
                } else if let Some(children) = document.children(leaf) {
                    if before {
                        pending.extend(children);
                    } else {
                        pending.extend(children.iter().rev());
                    }
                }
            }
        }
        None
    }
}
