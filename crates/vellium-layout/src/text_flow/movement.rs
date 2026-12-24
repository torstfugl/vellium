// SPDX-License-Identifier: MIT
//! Navigation over the rendered text, indexed once for each retained layout.
mod lines;
mod pointer;
use lines::OnLine;
use std::{collections::HashMap, ops::Range};

use unicode_segmentation::UnicodeSegmentation;
use vellium_mirror::Document;
use vellium_types::{
    NodeId,
    engine::{
        Affinity, CaretAlter, CaretDirection, CaretGranularity, CaretMove, CaretPosition,
        MovedCaret,
    },
};

use super::{Caret, FlowId, Flows, position, selectability};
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

/// Entry and exit ranks let element child offsets compare with points deep
/// inside the child without rewalking the tree on each keystroke.
#[derive(Debug)]
struct OrderIndex(HashMap<NodeId, Range<usize>>);

impl OrderIndex {
    fn new(doc: &Document) -> Self {
        let mut order = HashMap::<NodeId, Range<usize>>::new();
        let mut stack = vec![(doc.root(), false)];
        let mut rank = 0;
        while let Some((node, exit)) = stack.pop() {
            if exit {
                order.get_mut(&node).unwrap().end = rank;
            } else {
                order.insert(node, rank..rank);
                stack.push((node, true));
                stack.extend(
                    doc.children(node)
                        .unwrap_or_default()
                        .iter()
                        .rev()
                        .map(|&child| (child, false)),
                );
            }
            rank += 1;
        }
        Self(order)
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

#[derive(Debug)]
pub(super) struct Navigation {
    order: OrderIndex,
    units: Vec<Unit>,
}

#[derive(Clone, Copy)]
struct Edge {
    index: usize,
    end: bool,
}

impl Navigation {
    fn new(flows: &Flows, geometry: &Geometry<'_>) -> Self {
        let doc = geometry.document;
        let order = OrderIndex::new(doc);
        let mut units = Vec::new();
        for (&fid, flow) in &flows.flows {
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
                let (Some(start), Some(end)) =
                    (position(doc, head, false), position(doc, tail, true))
                else {
                    continue;
                };
                let (Some(lo), Some(hi)) = (order.point(doc, start), order.point(doc, end)) else {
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
                    start,
                    end,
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
        for f in geometry.tree.nodes.values() {
            if f.kind != vellium_types::fragment::FragmentKind::Box
                || !doc.children(f.owner).is_some_and(|c| c.is_empty())
                || !selectability::editable(doc, f.owner)
                || selectability::block(doc, f.owner) != f.owner
            {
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
            let (at, end) = if rule {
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
            let Some(hi) = order.point(doc, end) else {
                continue;
            };
            let Some(rank) = order.point(doc, at) else {
                continue;
            };
            let point = vellium_types::Point {
                x: f.border_box.origin.x + f.border.left + f.padding.left,
                y: f.border_box.origin.y + f.border.top + f.padding.top,
            };
            units.push(Unit {
                start: at,
                end,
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
        Self { order, units }
    }

    fn position(&self, edge: Edge) -> CaretPosition {
        let u = &self.units[edge.index];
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
        let next = self.units.partition_point(|unit| unit.hi <= rank);
        let Some([before, after]) = next
            .checked_sub(1)
            .and_then(|index| self.units.get(index..=next))
        else {
            return at;
        };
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
        let i = self.units.partition_point(|u| u.hi <= at);
        let rtl = self
            .units
            .get(i)
            .or(self.units.last())
            .is_some_and(|u| u.rtl_block);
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
        let right = self.units.partition_point(|unit| unit.hi <= anchor);
        let Some(pair) = right.checked_sub(1).and_then(|i| self.units.get(i..=right)) else {
            return;
        };
        let [before, after] = pair else { return };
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
                    self.units[i].host == req.scope
                } else {
                    self.units[i].selectable
                }
        };
        let after = self.units.partition_point(|u| u.hi <= from);
        let before = self.units.partition_point(|u| u.lo < from);
        let next = (after..limits.end).find(|&i| allowed(i));
        let prev = (limits.start..before).rev().find(|&i| allowed(i));
        let up = prev.map(|index| Edge { index, end: true });
        let down = next.map(|index| Edge { index, end: false });
        let empty = after
            .checked_sub(1)
            .filter(|&i| allowed(i) && self.units[i].lo == from && self.units[i].hi == from);
        let current = if let Some(i) = empty {
            Some(Edge {
                index: i,
                end: false,
            })
        } else if req.from.affinity == Affinity::Upstream
            && prev.is_some_and(|i| self.units[i].hi == from)
        {
            up
        } else if next.is_some_and(|i| self.units[i].lo == from) {
            down
        } else if prev.is_some_and(|i| {
            // After a break is on the line of what follows it. After all
            // that a block holds is still on the block's last line.
            let block = self.units[i].block;
            let ends = next.is_none_or(|j| self.units[j].block != block);
            let inside = self
                .order
                .0
                .get(&block)
                .is_some_and(|b| b.start <= from.0 && from.0 <= b.end);
            // At the end of a node where the line wraps, it is on the next line.
            let wraps = req.from.affinity == Affinity::Downstream
                && next.is_some_and(|j| self.units[j].visual.line != self.units[i].visual.line);
            if self.units[i].hi == from {
                ends || !self.units[i].newline && !wraps
            } else {
                ends && inside
            }
        }) {
            up
        } else {
            down.or(up)
        }?;
        let rtl = self.units[current.index].rtl_block;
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
        let from = if prev.is_none_or(|i| self.units[i].hi < from)
            && next.is_none_or(|i| self.units[i].lo > from)
        {
            let unit = &self.units[current.index];
            if current.end { unit.hi } else { unit.lo }
        } else {
            from
        };
        // A BR that ends its block is no stop of its own, only what holds the
        // last line open.
        let ends_block = |i: usize| {
            let unit = &self.units[i];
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
            && (!forward || from >= self.units[i].lo)
        {
            let edge = if forward {
                let after = (i + 1..limits.end).find(|&j| allowed(j));
                after.map(|index| Edge { index, end: false })
            } else {
                // The line's text ends before the BR, if it has any.
                let text = i.checked_sub(1).filter(|&j| {
                    allowed(j)
                        && self.units[j].block == self.units[i].block
                        && !self.units[j].newline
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
            let block_break = self.units[p].block != self.units[n].block;
            let skipped = n != p + 1;
            let at_edge = if forward {
                from >= self.units[p].hi && from < self.units[n].lo
            } else {
                from <= self.units[n].lo && from > self.units[p].hi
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
                let unit = &self.units[i];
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
                            && self.units[j].flow == unit.flow
                            && (forward || !self.units[j].newline)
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
                        .filter(|&j| allowed(j) && self.units[j].flow == unit.flow)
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
                let neighbor = |i| {
                    step(i).filter(|&j| allowed(j) && self.units[j].block == self.units[i].block)
                };
                // A break ends a word, and is passed on its own.
                if self.units[i].newline {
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
                if self.units[i].kind == WordKind::Space {
                    while self.units[i].kind == WordKind::Space {
                        let next = neighbor(i);
                        // Backward, a break goes with the spaces after it.
                        if !forward && let Some(j) = next.filter(|&j| self.units[j].newline) {
                            return result(self.position(Edge {
                                index: j,
                                end: false,
                            }));
                        }
                        let Some(j) = next.filter(|&j| !self.units[j].newline) else {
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
                    && self.units[j].word == self.units[i].word
                    && self.units[j].flow == self.units[i].flow
                {
                    i = j;
                }
                if forward && platform == EditingPlatform::Windows {
                    let mut j = i;
                    while let Some(k) = neighbor(j) {
                        if self.units[k].kind != WordKind::Space {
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
    pub(crate) fn move_caret(
        &mut self,
        geometry: &Geometry<'_>,
        platform: EditingPlatform,
        request: CaretMove,
    ) -> Option<MovedCaret> {
        let nav = self.navigation(geometry);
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

    fn navigation(&mut self, geometry: &Geometry<'_>) -> &Navigation {
        if self.movement.is_none() {
            self.movement = Some(Navigation::new(self, geometry));
        }
        self.movement.as_ref().unwrap()
    }
}
