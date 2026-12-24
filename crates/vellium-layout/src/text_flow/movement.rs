// SPDX-License-Identifier: MIT
//! Navigation over the rendered text. The text around the caret is indexed once
//! for each retained layout, and more of it only when a move gets that far.
mod lines;
mod pointer;
use lines::OnLine;
use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
    ops::Range,
};

use rustc_hash::FxHashMap;
use unicode_segmentation::UnicodeSegmentation;
use vellium_mirror::Document;
use vellium_types::{
    NodeId,
    engine::{
        Affinity, CaretAlter, CaretDirection, CaretGranularity, CaretMove, CaretPosition,
        MovedCaret,
    },
};

use super::{Caret, FlowId, Flows, position, selectability, selection::path};
use crate::query::Geometry;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EditingPlatform {
    #[cfg_attr(target_os = "windows", default)]
    Windows,
    #[cfg_attr(target_os = "macos", default)]
    Mac,
    #[cfg_attr(not(any(target_os = "windows", target_os = "macos")), default)]
    Unix,
}

type Order = (usize, u64);

/// How much text on either side of the caret is indexed first for a move over
/// a character or word, in UTF-16 units, and for one over lines and more.
const NEAR: usize = 128;
const REACH: usize = 512;
/// How much more is indexed each time that is not enough.
const GROWTH: usize = 16;
/// What a node counts for beside its text.
const NODE: usize = 8;

/// The node after another one in document order.
fn following(doc: &Document, node: NodeId) -> Option<NodeId> {
    if let Some(&child) = doc.children(node).and_then(<[_]>::first) {
        return Some(child);
    }
    std::iter::successors(Some(node), |&n| doc.parent(n)).find_map(|n| doc.next_sibling(n))
}

/// The node before another one in document order.
fn preceding(doc: &Document, node: NodeId) -> Option<NodeId> {
    let Some(sibling) = doc.previous_sibling(node) else {
        return doc.parent(node);
    };
    Some(last_in(doc, sibling))
}

fn last_in(doc: &Document, node: NodeId) -> NodeId {
    std::iter::successors(Some(node), |&n| doc.children(n)?.last().copied())
        .last()
        .unwrap_or(node)
}

/// Goes from a node until `reach` is used up, of which the node itself takes
/// `first`. Returns where it stops and whether there is more after that.
fn walk(
    doc: &Document,
    mut node: NodeId,
    first: usize,
    reach: usize,
    step: impl Fn(&Document, NodeId) -> Option<NodeId>,
) -> (NodeId, bool) {
    let mut left = reach;
    let mut cost = NODE + first;
    while let Some(next) = step(doc, node) {
        if left < cost {
            return (node, true);
        }
        left -= cost;
        node = next;
        cost = NODE + doc.text(node).map_or(0, <[_]>::len);
    }
    (node, false)
}

/// Entry and exit ranks let element child offsets compare with points deep
/// inside the child without rewalking the tree on each keystroke. The nodes
/// of a part of the document and those around it have them.
#[derive(Debug)]
struct OrderIndex(FxHashMap<NodeId, Range<usize>>);

impl OrderIndex {
    /// Ranks the nodes from `first` to `last`, and lists them in order.
    fn new(doc: &Document, first: NodeId, last: NodeId) -> (Self, Vec<NodeId>) {
        let mut order = FxHashMap::<NodeId, Range<usize>>::default();
        let mut around: Vec<_> =
            std::iter::successors(doc.parent(first), |&node| doc.parent(node)).collect();
        around.reverse();
        let mut nodes = Vec::new();
        let mut rank = 0;
        let mut next = || {
            rank += 1;
            rank - 1
        };
        for node in around {
            let rank = next();
            order.insert(node, rank..rank);
        }
        let mut node = first;
        loop {
            let rank = next();
            order.insert(node, rank..rank);
            nodes.push(node);
            if node == last {
                break;
            }
            if let Some(&child) = doc.children(node).and_then(<[_]>::first) {
                node = child;
                continue;
            }
            let sibling = loop {
                order.get_mut(&node).unwrap().end = next();
                if let Some(sibling) = doc.next_sibling(node) {
                    break Some(sibling);
                }
                let Some(parent) = doc.parent(node) else {
                    break None;
                };
                node = parent;
            };
            let Some(sibling) = sibling else { break };
            node = sibling;
        }
        for node in std::iter::successors(Some(node), |&node| doc.parent(node)) {
            if let Some(ranks) = order.get_mut(&node) {
                ranks.end = next();
            }
        }
        (Self(order), nodes)
    }

    fn point(&self, doc: &Document, (node, offset): Caret) -> Option<Order> {
        let ranks = self.0.get(&node)?;
        if let Some(text) = doc.text(node) {
            return ((offset as usize) <= text.len())
                .then_some((ranks.start, u64::from(offset) + 1));
        }
        let children = doc.children(node)?;
        if offset as usize == children.len() {
            Some((ranks.end, 0))
        } else {
            Some((self.0.get(children.get(offset as usize)?)?.start, 0))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordKind {
    Space,
    Text,
    Punctuation,
}

#[derive(Debug)]
struct Unit {
    start: Caret,
    end: Caret,
    lo: Order,
    hi: Order,
    /// `None` for an empty block, which has no text.
    flow: Option<FlowId>,
    word: usize,
    sentence: usize,
    visual: OnLine,
    kind: WordKind,
    block: NodeId,
    newline: bool,
    host: Option<NodeId>,
    selectable: bool,
    rtl_block: bool,
}

/// The rendered text of the whole document, or of a part around some carets.
#[derive(Debug)]
pub(super) struct Navigation {
    order: OrderIndex,
    units: Vec<Unit>,
    /// Whether text before and after was left out.
    cut: [bool; 2],
    /// An answer looked at where text was left out, so it can be wrong.
    short: Cell<bool>,
}

#[derive(Clone, Copy)]
struct Edge {
    index: usize,
    end: bool,
}

impl Navigation {
    /// Indexes the text around some carets as far as `reach`, or all of it.
    /// `None` if one of them is not in the document.
    fn new(
        flows: &Flows,
        geometry: &Geometry<'_>,
        around: &[Caret],
        reach: Option<usize>,
    ) -> Option<Self> {
        let doc = geometry.document;
        let (mut first, mut last) = (doc.root(), last_in(doc, doc.root()));
        let mut cut = [false; 2];
        if let Some(reach) = reach {
            let mut ends = around
                .iter()
                .map(|&caret| Some((path(doc, caret)?, caret)))
                .collect::<Option<Vec<_>>>()?;
            ends.sort_unstable();
            let at = |(node, offset): Caret| {
                let children = doc.children(node).unwrap_or_default();
                children
                    .get(offset as usize)
                    .copied()
                    .unwrap_or_else(|| last_in(doc, node))
            };
            // Only the text on the way counts, not all that the caret is in.
            let (start, end) = (ends.first()?.1, ends.last()?.1);
            let before = doc.text(start.0).map_or(0, |_| start.1 as usize);
            let after = doc
                .text(end.0)
                .map_or(0, |text| text.len().saturating_sub(end.1 as usize));
            (first, cut[0]) = walk(doc, at(start), before, reach, preceding);
            (last, cut[1]) = walk(doc, at(end), after, reach, following);
        }
        let (order, nodes) = OrderIndex::new(doc, first, last);
        let start = order.0[&first].start;
        // Text with an end that has no rank, and all after it, is left out.
        let mut end = (usize::MAX, 0);
        let mut units = Vec::new();
        let within: BTreeSet<_> = nodes.iter().flat_map(|&node| flows.of_text(node)).collect();
        for fid in within {
            let flow = &flows.flows[&fid];
            // Inline edges and generated bidi controls have no DOM characters.
            // Segment the joined stream so a mark boundary cannot split a word
            // or an extended grapheme.
            let mut text = String::new();
            let mut map = Vec::new();
            for source in flow.sources.iter() {
                map.push((text.len(), source));
                text.push_str(&flow.text[source.byte as usize..flow.end_of(source)]);
            }
            let stops = OnLine::positions(flow);
            let sentences: Vec<_> = text
                .split_sentence_bound_indices()
                .map(|(i, _)| i)
                .collect();
            let mut words = words(&text).into_iter().peekable();
            let mut word = 0;
            let mut kind = WordKind::Space;
            let mut styles = HashMap::new();
            for (offset, g) in text.grapheme_indices(true) {
                while let Some(&(at, part)) = words.peek()
                    && at <= offset
                {
                    let next = if part.chars().all(char::is_whitespace) {
                        WordKind::Space
                    } else if part.chars().any(char::is_alphanumeric) {
                        WordKind::Text
                    } else {
                        WordKind::Punctuation
                    };
                    if next != WordKind::Punctuation || next != kind {
                        word += 1;
                    }
                    kind = next;
                    words.next();
                }
                let first = map.partition_point(|m| m.0 < offset);
                let last = map.partition_point(|m| m.0 < offset + g.len()) - 1;
                let head = map[first].1;
                let tail = map[last].1;
                let (Some(from), Some(to)) =
                    (position(doc, head, false), position(doc, tail, true))
                else {
                    continue;
                };
                let Some(lo) = order.point(doc, from).filter(|lo| lo.0 >= start) else {
                    continue;
                };
                let Some(hi) = order.point(doc, to) else {
                    end = end.min(lo);
                    continue;
                };
                let (block, host, selectable) =
                    *styles.entry(head.range.node).or_insert_with(|| {
                        (
                            selectability::block(doc, head.range.node),
                            selectability::editing_host(doc, head.range.node),
                            selectability::selectable(doc, head.range.node, false),
                        )
                    });
                let byte = head.byte as usize;
                let Some((_, visual)) = stops
                    .get(stops.partition_point(|(r, _)| r.end <= byte))
                    .filter(|(r, _)| r.contains(&byte))
                else {
                    continue;
                };
                units.push(Unit {
                    visual: stops
                        .get(stops.partition_point(|(r, _)| r.end <= tail.byte as usize))
                        .map_or(*visual, |(_, last)| visual.through(*last)),
                    sentence: sentences.partition_point(|&s| s <= offset),
                    start: from,
                    end: to,
                    lo,
                    hi,
                    flow: Some(fid),
                    word,
                    kind,
                    block,
                    host,
                    selectable,
                    newline: g == "\n",
                    rtl_block: flow.layout.is_rtl(),
                });
            }
        }
        // Empty editable blocks contribute an actual line even though Parley
        // has no text to shape for them.
        let empty = nodes.iter().filter(|&&node| {
            doc.children(node).is_some_and(|c| c.is_empty())
                && doc.text(node).is_none()
                && selectability::editable(doc, node)
                && selectability::block(doc, node) == node
        });
        for f in empty.flat_map(|&node| geometry.boxes(node)) {
            if f.kind != vellium_types::fragment::FragmentKind::Box {
                continue;
            }
            // A block without height has no line to show a caret on, unless it
            // is the whole host.
            let host = selectability::editing_host(doc, f.owner);
            if f.border_box.size.height <= 0. && host != Some(f.owner) {
                continue;
            }
            // A rule is one character of its parent's.
            let rule = doc.html_element(f.owner) == Some("hr");
            let (at, to) = if rule {
                let Some(parent) = doc.parent(f.owner) else {
                    continue;
                };
                let index = doc
                    .children(parent)
                    .unwrap_or_default()
                    .iter()
                    .position(|&child| child == f.owner)
                    .unwrap_or_default() as u32;
                ((parent, index), (parent, index + 1))
            } else {
                ((f.owner, 0), (f.owner, 0))
            };
            let Some(rank) = order.point(doc, at).filter(|at| at.0 >= start) else {
                continue;
            };
            let Some(hi) = order.point(doc, to) else {
                end = end.min(rank);
                continue;
            };
            let point = vellium_types::Point {
                x: f.border_box.origin.x + f.border.left + f.padding.left,
                y: f.border_box.origin.y + f.border.top + f.padding.top,
            };
            units.push(Unit {
                start: at,
                end: to,
                lo: rank,
                hi,
                flow: None,
                word: 0,
                sentence: 0,
                kind: WordKind::Space,
                newline: false,
                block: f.owner,
                host,
                selectable: true,
                rtl_block: doc.computed_style(f.owner).is_some_and(|css| {
                    *css.get_direction() == style::computed_values::direction::T::Rtl
                }),
                visual: OnLine::empty(f.id, point),
            });
        }
        units.sort_by_key(|u| u.lo);
        units.truncate(units.partition_point(|u| u.lo < end));
        Some(Self {
            order,
            units,
            cut,
            short: Cell::new(false),
        })
    }

    /// The unit at an index. The outermost ones stand for what was left out.
    fn unit(&self, index: usize) -> &Unit {
        if self.cut[0] && index == 0 || self.cut[1] && index + 1 == self.units.len() {
            self.short.set(true);
        }
        &self.units[index]
    }

    /// The index of the first unit for which `before` does not hold.
    fn search(&self, before: impl Fn(&Unit) -> bool) -> usize {
        let index = self.units.partition_point(before);
        if self.cut[0] && index == 0 || self.cut[1] && index == self.units.len() {
            self.short.set(true);
        }
        index
    }

    fn position(&self, edge: Edge) -> CaretPosition {
        let u = self.unit(edge.index);
        let (node, offset) = if edge.end { u.end } else { u.start };
        CaretPosition {
            node,
            offset,
            // After a break the caret is on the next line.
            affinity: if edge.end && !u.newline {
                Affinity::Upstream
            } else {
                Affinity::Downstream
            },
        }
    }

    /// A caret where a node's text starts is, in Chromium, after what stands
    /// before it on the line.
    pub(super) fn canonical(&self, doc: &Document, at: CaretPosition) -> CaretPosition {
        let Some(rank) = self.order.point(doc, (at.node, at.offset)) else {
            return at;
        };
        let next = self.search(|unit| unit.hi <= rank);
        if next == 0 || next == self.units.len() {
            return at;
        }
        let (before, after) = (self.unit(next - 1), self.unit(next));
        if after.lo != rank
            || before.end.0 == after.start.0
            || !doc.is_text(after.start.0)
            || before.newline
            || before.flow != after.flow
            || before.block != after.block
            || before.host != after.host
        {
            return at;
        }
        let end = self.position(Edge {
            index: next - 1,
            end: true,
        });
        // Where the line wraps, it stays on the line it was on.
        let wraps = before.visual.line != after.visual.line;
        CaretPosition {
            affinity: if wraps { at.affinity } else { end.affinity },
            ..end
        }
    }

    /// Whether a move in `direction` from `at` goes forward in the DOM.
    fn is_forward(&self, at: Order, direction: CaretDirection) -> bool {
        let i = self.search(|u| u.hi <= at);
        let last = self.units.len().checked_sub(1);
        let rtl = last.is_some_and(|last| self.unit(i.min(last)).rtl_block);
        match direction {
            CaretDirection::Forward | CaretDirection::Down => true,
            CaretDirection::Backward | CaretDirection::Up => false,
            CaretDirection::Right => !rtl,
            CaretDirection::Left => rtl,
        }
    }

    /// At the join between two Text nodes a directed range uses the
    /// boundary on the selected side. Returning to the join collapses to
    /// the preceding text end, as Chromium does for a character extension.
    fn canonicalize_extension(&self, doc: &Document, req: CaretMove, moved: &mut MovedCaret) {
        let (Some(anchor), Some(focus)) = (
            self.order.point(doc, (req.anchor.node, req.anchor.offset)),
            self.order
                .point(doc, (moved.focus.node, moved.focus.offset)),
        ) else {
            return;
        };
        let right = self.search(|unit| unit.hi <= anchor);
        if right == 0 || right == self.units.len() {
            return;
        }
        let (before, after) = (self.unit(right - 1), self.unit(right));
        if before.flow != after.flow
            || before.block != after.block
            || before.host != after.host
            || before.end.0 == after.start.0
            || !doc.is_text(before.end.0)
            || !doc.is_text(after.start.0)
            || anchor > after.lo
            || req.scope.is_none() && !(before.selectable && after.selectable)
            || req.scope.is_some() && req.scope != before.host
        {
            return;
        }
        let forward = focus > after.lo;
        let canonical = self.position(Edge {
            index: if forward { right } else { right - 1 },
            end: !forward,
        });
        if focus >= before.hi && focus <= after.lo {
            moved.focus = canonical;
        }
        if (canonical.node, canonical.offset) != (req.anchor.node, req.anchor.offset) {
            moved.canonical_anchor = Some(canonical);
        }
    }

    fn request(
        &self,
        geometry: &Geometry<'_>,
        req: CaretMove,
        platform: EditingPlatform,
    ) -> Option<MovedCaret> {
        let doc = geometry.document;
        let from = self.order.point(doc, (req.from.node, req.from.offset))?;
        let anchor = self
            .order
            .point(doc, (req.anchor.node, req.anchor.offset))?;
        let scope = self.order.0.get(&req.scope.unwrap_or(doc.root()))?;
        if [from, anchor]
            .iter()
            .any(|p| p.0 < scope.start || p.0 > scope.end)
        {
            return None;
        }
        let limits = self.units.partition_point(|u| u.lo.0 < scope.start)
            ..self.units.partition_point(|u| u.lo.0 <= scope.end);
        let allowed = |i: usize| {
            limits.contains(&i)
                && if req.scope.is_some() {
                    self.unit(i).host == req.scope
                } else {
                    self.unit(i).selectable
                }
        };
        let after = self.search(|u| u.hi <= from);
        let before = self.search(|u| u.lo < from);
        let next = (after..limits.end).find(|&i| allowed(i));
        let prev = (limits.start..before).rev().find(|&i| allowed(i));
        let up = prev.map(|index| Edge { index, end: true });
        let down = next.map(|index| Edge { index, end: false });
        let empty = after
            .checked_sub(1)
            .filter(|&i| allowed(i) && self.unit(i).lo == from && self.unit(i).hi == from);
        let current = if let Some(i) = empty {
            Some(Edge {
                index: i,
                end: false,
            })
        } else if req.from.affinity == Affinity::Upstream
            && prev.is_some_and(|i| self.unit(i).hi == from)
        {
            up
        } else if next.is_some_and(|i| self.unit(i).lo == from) {
            down
        } else if prev.is_some_and(|i| {
            // After a break is on the line of what follows it. After all
            // that a block holds is still on the block's last line.
            let block = self.unit(i).block;
            let ends = next.is_none_or(|j| self.unit(j).block != block);
            let inside = self
                .order
                .0
                .get(&block)
                .is_some_and(|b| b.start <= from.0 && from.0 <= b.end);
            // At the end of a node where the line wraps, it is on the next line.
            let wraps = req.from.affinity == Affinity::Downstream
                && next.is_some_and(|j| self.unit(j).visual.line != self.unit(i).visual.line);
            if self.unit(i).hi == from {
                ends || !self.unit(i).newline && !wraps
            } else {
                ends && inside
            }
        }) {
            up
        } else {
            down.or(up)
        }?;
        let rtl = self.unit(current.index).rtl_block;
        let forward = match req.direction {
            CaretDirection::Forward | CaretDirection::Down => true,
            CaretDirection::Backward | CaretDirection::Up => false,
            CaretDirection::Right => !rtl,
            CaretDirection::Left => rtl,
        };
        let result = |focus| {
            Some(MovedCaret {
                canonical_anchor: None,
                focus,
                x_hint: None,
            })
        };
        if req.granularity == CaretGranularity::Character
            && req.alter == CaretAlter::Move
            && from != anchor
        {
            return result(if (anchor > from) == forward {
                req.anchor
            } else {
                req.from
            });
        }
        // Between two nodes the caret shows beside text, and moves from there.
        let from = if prev.is_none_or(|i| self.unit(i).hi < from)
            && next.is_none_or(|i| self.unit(i).lo > from)
        {
            let unit = &self.unit(current.index);
            if current.end { unit.hi } else { unit.lo }
        } else {
            from
        };
        // A BR that ends its block is no stop of its own, only what holds the
        // last line open.
        let ends_block = |i: usize| {
            let unit = &self.unit(i);
            let last = self
                .units
                .get(i + 1)
                .is_none_or(|after| after.block != unit.block || after.flow != unit.flow);
            unit.newline && !doc.is_text(unit.start.0) && last
        };
        if matches!(
            req.granularity,
            CaretGranularity::Character | CaretGranularity::Word
        ) && let Some(i) = (if forward { next } else { prev }).filter(|&i| ends_block(i))
            && (!forward || from >= self.unit(i).lo)
        {
            let edge = if forward {
                let after = (i + 1..limits.end).find(|&j| allowed(j));
                after.map(|index| Edge { index, end: false })
            } else {
                // The line's text ends before the BR, if it has any.
                let text = i.checked_sub(1).filter(|&j| {
                    allowed(j) && self.unit(j).block == self.unit(i).block && !self.unit(j).newline
                });
                Some(text.map_or(
                    Edge {
                        index: i,
                        end: false,
                    },
                    |index| Edge { index, end: true },
                ))
            };
            return result(edge.map_or(req.from, |edge| self.position(edge)));
        }
        // A paragraph boundary and a noneditable island each contribute a
        // character stop even though neither has a character in the text run.
        if let (Some(p), Some(n)) = (prev, next)
            && p < n
        {
            let block_break = self.unit(p).block != self.unit(n).block;
            let skipped = n != p + 1;
            let at_edge = if forward {
                from >= self.unit(p).hi && from < self.unit(n).lo
            } else {
                from <= self.unit(n).lo && from > self.unit(p).hi
            };
            if at_edge
                && (block_break || skipped)
                && matches!(
                    req.granularity,
                    CaretGranularity::Character | CaretGranularity::Word
                )
            {
                return result(self.position(Edge {
                    index: if forward { n } else { p },
                    end: !forward,
                }));
            }
        }
        let edge = match req.granularity {
            CaretGranularity::Character => {
                let Some(i) = (if forward { next } else { prev }) else {
                    return result(req.from);
                };
                let unit = self.unit(i);
                let mut edge = Edge {
                    index: i,
                    end: forward,
                };
                // BR is represented by its parent's child slots, but a move
                // across it lands in adjacent text. A preceding LF already
                // ends a line, so the stop before BR stays in its parent.
                if unit.newline && !doc.is_text(unit.start.0) {
                    let adjacent = if forward {
                        i.checked_add(1)
                    } else {
                        i.checked_sub(1)
                    };
                    if let Some(j) = adjacent.filter(|&j| {
                        allowed(j)
                            && self.unit(j).flow == unit.flow
                            && (forward || !self.unit(j).newline)
                    }) {
                        edge = Edge {
                            index: j,
                            end: !forward,
                        };
                    }
                }
                // Passing a soft wrap's collapsed space lands at the start of
                // the next line, as Chromium's Right does.
                if forward
                    && unit.visual.wraps()
                    && let Some(j) = i
                        .checked_add(1)
                        .filter(|&j| allowed(j) && self.unit(j).flow == unit.flow)
                {
                    edge = Edge {
                        index: j,
                        end: false,
                    };
                }
                edge
            }
            CaretGranularity::Word => {
                let Some(mut i) = (if forward { next } else { prev }) else {
                    return result(req.from);
                };
                let step = |i: usize| {
                    if forward {
                        i.checked_add(1)
                    } else {
                        i.checked_sub(1)
                    }
                };
                let neighbor =
                    |i| step(i).filter(|&j| allowed(j) && self.unit(j).block == self.unit(i).block);
                // A break ends a word, and is passed on its own.
                if self.unit(i).newline {
                    return result(self.position(match neighbor(i) {
                        Some(j) => Edge {
                            index: j,
                            end: !forward,
                        },
                        None => Edge {
                            index: i,
                            end: forward,
                        },
                    }));
                }
                if self.unit(i).kind == WordKind::Space {
                    while self.unit(i).kind == WordKind::Space {
                        let next = neighbor(i);
                        // Backward, a break goes with the spaces after it.
                        if !forward && let Some(j) = next.filter(|&j| self.unit(j).newline) {
                            return result(self.position(Edge {
                                index: j,
                                end: false,
                            }));
                        }
                        let Some(j) = next.filter(|&j| !self.unit(j).newline) else {
                            return result(self.position(Edge {
                                index: i,
                                end: forward,
                            }));
                        };
                        i = j;
                    }
                    if forward && platform == EditingPlatform::Windows {
                        return result(self.position(Edge {
                            index: i,
                            end: false,
                        }));
                    }
                }
                while let Some(j) = neighbor(i)
                    && self.unit(j).word == self.unit(i).word
                    && self.unit(j).flow == self.unit(i).flow
                {
                    i = j;
                }
                if forward && platform == EditingPlatform::Windows {
                    let mut j = i;
                    while let Some(k) = neighbor(j) {
                        if self.unit(k).kind != WordKind::Space {
                            if j != i {
                                return result(self.position(Edge {
                                    index: k,
                                    end: false,
                                }));
                            }
                            break;
                        }
                        j = k;
                    }
                }
                Edge {
                    index: i,
                    end: forward,
                }
            }
            _ => return self.structural(geometry, req, current, forward, limits.clone(), allowed),
        };
        result(self.position(edge))
    }
}

/// The words of a text by their byte offsets. A full stop or colon between
/// letters ends a word in Chromium's ICU, which Unicode's own rules join.
fn words(text: &str) -> Vec<(usize, &str)> {
    let mut words = Vec::new();
    for (at, word) in text.split_word_bound_indices() {
        let mut start = 0;
        for (index, stop) in word.match_indices(['.', ':', '\u{ff0e}', '\u{fe55}', '\u{ff1a}']) {
            let end = index + stop.len();
            let numeric = |c: Option<char>| c.is_some_and(char::is_numeric);
            if numeric(word[..index].chars().next_back()) && numeric(word[end..].chars().next()) {
                continue;
            }
            words.push((at + start, &word[start..index]));
            words.push((at + index, stop));
            start = end;
        }
        words.push((at + start, &word[start..]));
    }
    words.retain(|(_, word)| !word.is_empty());
    words
}

impl Flows {
    /// Moves a caret or a selection's focus. `whole` indexes all text first,
    /// to compare with what the text around the caret gives.
    pub(crate) fn move_caret(
        &mut self,
        geometry: &Geometry<'_>,
        platform: EditingPlatform,
        request: CaretMove,
        whole: bool,
    ) -> Option<MovedCaret> {
        let doc = geometry.document;
        let around = [request.anchor, request.from].map(|at| (at.node, at.offset));
        let forward = request.direction == CaretDirection::Forward;
        if request.granularity == CaretGranularity::DocumentBoundary
            && request.alter == CaretAlter::Move
            && (forward || request.direction == CaretDirection::Backward)
        {
            // Nothing between the caret and there matters.
            let scope = request.scope.unwrap_or(doc.root());
            let slots = path(doc, (scope, 0))?;
            for caret in around {
                path(doc, caret).filter(|at| at.starts_with(&slots[..slots.len() - 1]))?;
            }
            let end = doc.children(scope)?.len() as u32;
            let at = (scope, if forward { end } else { 0 });
            return self.navigate(geometry, &[at], (!whole).then_some(NEAR), |nav| {
                nav.outermost(doc, request.scope, scope, forward)
            });
        }
        let reach = match request.granularity {
            CaretGranularity::Character | CaretGranularity::Word => NEAR,
            _ => REACH,
        };
        self.navigate(geometry, &around, (!whole).then_some(reach), |nav| {
            nav.moved(geometry, platform, request)
        })
    }

    /// Asks the index around some carets, and a larger one as long as the
    /// answer depends on text that it leaves out. Without a `reach` it has all
    /// text from the start.
    fn navigate<T>(
        &mut self,
        geometry: &Geometry<'_>,
        around: &[Caret],
        mut reach: Option<usize>,
        ask: impl Fn(&Navigation) -> Option<T>,
    ) -> Option<T> {
        let doc = geometry.document;
        let mut kept = self.movement.take().filter(|nav| {
            let knows = |&at| nav.order.point(doc, at).is_some();
            nav.cut == [false; 2] || reach.is_some() && around.iter().all(knows)
        });
        loop {
            let nav = match kept.take() {
                Some(nav) => nav,
                None => {
                    let nav = Navigation::new(self, geometry, around, reach)?;
                    reach = reach
                        .map(|reach| reach * GROWTH)
                        .filter(|&reach| reach <= REACH * GROWTH);
                    nav
                }
            };
            nav.short.set(false);
            let answer = ask(&nav);
            if !nav.short.get() {
                self.movement = Some(nav);
                return answer;
            }
        }
    }

    /// How many characters and empty lines the index for caret moves holds.
    pub(crate) fn indexed(&self) -> usize {
        self.movement.as_ref().map_or(0, |nav| nav.units.len())
    }
}

impl Navigation {
    /// The first or last position in a node.
    fn outermost(
        &self,
        doc: &Document,
        host: Option<NodeId>,
        scope: NodeId,
        forward: bool,
    ) -> Option<MovedCaret> {
        let ranks = self.order.0.get(&scope)?;
        let first = self.units.partition_point(|u| u.lo.0 < ranks.start);
        let end = self.units.partition_point(|u| u.lo.0 <= ranks.end);
        let allowed = |&index: &usize| {
            let unit = self.unit(index);
            if host.is_some() {
                unit.host == host
            } else {
                unit.selectable
            }
        };
        let index = if forward {
            (first..end).rev().find(allowed)
        } else {
            (first..end).find(allowed)
        };
        if index.is_none() {
            self.short.set(self.cut != [false; 2]);
        }
        let index = index?;
        let focus = self.position(Edge {
            index,
            end: forward && !self.unit(index).visual.trimmed(),
        });
        Some(MovedCaret {
            canonical_anchor: None,
            focus: self.canonical(doc, focus),
            x_hint: None,
        })
    }

    fn moved(
        &self,
        geometry: &Geometry<'_>,
        platform: EditingPlatform,
        request: CaretMove,
    ) -> Option<MovedCaret> {
        let nav = self;
        let doc = geometry.document;
        let mac_extend = platform == EditingPlatform::Mac && request.alter == CaretAlter::Extend;
        let anchor = nav
            .order
            .point(doc, (request.anchor.node, request.anchor.offset))?;
        let from = nav
            .order
            .point(doc, (request.from.node, request.from.offset))?;
        // Like NSTextView, Chromium on macOS grows a selection to a boundary
        // at the end the move heads for, even when that end is the anchor.
        if mac_extend
            && anchor != from
            && matches!(
                request.granularity,
                CaretGranularity::LineBoundary
                    | CaretGranularity::ParagraphBoundary
                    | CaretGranularity::DocumentBoundary
            )
            && (anchor > from) == nav.is_forward(from, request.direction)
        {
            let start = CaretMove {
                from: request.anchor,
                ..request
            };
            let grown = nav.request(geometry, start, platform)?;
            return Some(MovedCaret {
                canonical_anchor: Some(grown.focus),
                focus: request.from,
                x_hint: None,
            });
        }
        let mut moved = nav.request(geometry, request, platform)?;
        if request.alter == CaretAlter::Move {
            moved.focus = nav.canonical(doc, moved.focus);
        } else if moved.focus != request.from {
            nav.canonicalize_extension(doc, request, &mut moved);
            let focus = nav.order.point(doc, (moved.focus.node, moved.focus.offset));
            if focus.is_some_and(|focus| focus > anchor) {
                moved.focus = nav.canonical(doc, moved.focus);
            }
        }
        // A word, line or paragraph extension on macOS stops at the anchor
        // instead of crossing it.
        if mac_extend
            && anchor != from
            && matches!(
                request.granularity,
                CaretGranularity::Word | CaretGranularity::Line | CaretGranularity::Paragraph
            )
            && let Some(focus) = nav.order.point(doc, (moved.focus.node, moved.focus.offset))
            && (focus > anchor) != (from > anchor)
        {
            moved.focus = request.anchor;
            moved.canonical_anchor = None;
        }
        Some(moved)
    }
}
