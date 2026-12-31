// SPDX-License-Identifier: MIT
//! Scroll anchoring. A box that has scrolled holds on to something it shows,
//! and scrolls along when a layout moves that. It follows Chromium where that
//! differs from <https://drafts.csswg.org/css-scroll-anchoring/>.

use std::collections::BTreeSet;

use rustc_hash::FxHashSet;
use style::values::computed::OverflowAnchor;
use vellium_mirror::LayoutChanges;
use vellium_types::{
    NodeId, Point, Rect,
    fragment::{Fragment, FragmentContent, FragmentId, FragmentKind, PositionKind},
};

use crate::query::{Geometry, is_inline_slice, takes_transform};

/// What a scroller shows and holds on to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Anchor {
    owner: NodeId,
    /// The kind of its fragment, since an element's generated boxes are not
    /// its own.
    kind: FragmentKind,
    /// Where its top showed in the scroller when it was chosen.
    top: f32,
}

impl Anchor {
    pub fn owner(&self) -> NodeId {
        self.owner
    }
}

/// The nodes that do not have the boxes of the last layout any more, and the
/// styles that keep a scroller where it is.
pub(crate) struct Edits<'a> {
    changes: &'a LayoutChanges,
    replaced: FxHashSet<NodeId>,
}

impl<'a> Edits<'a> {
    pub fn new(changes: &'a LayoutChanges) -> Self {
        let lists = changes.children.values();
        let replaced = lists.flat_map(|list| list.inserted.iter().chain(&list.removed));
        Self {
            changes,
            replaced: replaced.chain(&changes.moved).copied().collect(),
        }
    }
}

pub(crate) struct Anchoring<'a> {
    pub geometry: Geometry<'a>,
    /// Anonymous table boxes.
    pub anonymous: &'a BTreeSet<FragmentId>,
    pub edits: &'a Edits<'a>,
}

/// Where the space of the fragments in a box shows in the scroller, or nothing
/// if a transform or a sticky box is in between.
type Base = Option<Point>;

struct Search<'a> {
    scroller: &'a Fragment,
    visible: Rect,
    /// The text whose lines were looked at last, and the top of its first.
    text: Option<(NodeId, f32)>,
}

impl<'a> Anchoring<'a> {
    /// The anchor to go into a layout with, from the last one's fragments.
    pub fn choose(&self, scroller: &'a Fragment, kept: Option<Anchor>) -> Option<Anchor> {
        let frame = scroller.scroll.as_deref()?;
        if !frame.scroll_y || frame.offset.y == 0.0 || self.opts_out(frame.owner) {
            return None;
        }
        if kept.is_some_and(|anchor| self.is_kept(anchor.owner, frame.owner)) {
            return kept;
        }
        let mut search = Search {
            scroller,
            visible: self.geometry.tree.resolve(scroller.id, frame.scrollport),
            text: None,
        };
        let origin = self.geometry.tree.origin(scroller.id);
        let base = origin.offset(Point {
            x: -frame.offset.x,
            y: -frame.offset.y,
        });
        let found = self
            .focused_editor(&mut search)
            .or_else(|| self.inside(&mut search, scroller, Some(base)))?;
        Some(Anchor {
            top: found.top - search.visible.origin.y,
            ..found
        })
    }

    /// How far a layout moved the anchor. Both places are rounded first, as
    /// they are where they paint.
    pub fn moved(&self, scroller: &Fragment, anchor: Anchor) -> Option<f32> {
        let fragment = self.find(anchor)?;
        let around = self.geometry.ancestors(fragment);
        if !around.into_iter().any(|around| around.id == scroller.id) {
            return None;
        }
        let round = |top: f32| (top + 0.5).floor();
        // The scroller itself can have moved too.
        let port = scroller.scroll.as_deref()?.scrollport;
        let start = self.geometry.tree.resolve(scroller.id, port).origin.y;
        let top = self.shown(scroller, fragment).origin.y - start;
        Some(round(top) - round(anchor.top))
    }

    /// Whether the size or place of a box from the anchor to the scroller has
    /// another style, or something in the scroller left the flow or came back.
    pub fn is_held(&self, anchor: Anchor, scroller: NodeId) -> bool {
        let changes = self.edits.changes;
        let document = self.geometry.document;
        let around = |node| std::iter::successors(Some(node), |&node| document.flat_parent(node));
        if !changes.placed.is_empty() {
            for node in around(anchor.owner) {
                if changes.placed.contains(&node) {
                    return true;
                }
                if node == scroller {
                    break;
                }
            }
        }
        let mut lifted = changes.lifted.iter();
        lifted.any(|&node| around(node).any(|node| node == scroller))
    }

    fn opts_out(&self, node: NodeId) -> bool {
        let style = self.geometry.document.computed_style(node);
        style.is_some_and(|css| css.get_box().overflow_anchor == OverflowAnchor::None)
    }

    /// Whether a node still has the boxes that the last layout made.
    fn has_boxes(&self, node: NodeId) -> bool {
        !self.edits.replaced.contains(&node)
            && (!self.edits.changes.styles.contains(&node)
                || self
                    .geometry
                    .document
                    .computed_style(node)
                    .is_some_and(|css| !css.get_display().is_none()))
    }

    fn is_kept(&self, anchor: NodeId, scroller: NodeId) -> bool {
        let document = self.geometry.document;
        let mut around = std::iter::successors(Some(anchor), |&node| document.flat_parent(node));
        around
            .find(|&node| node == scroller || !self.has_boxes(node))
            .is_some_and(|node| node == scroller)
    }

    /// The box of a focused editor, or what shows in it, comes first.
    fn focused_editor(&self, search: &mut Search<'a>) -> Option<Anchor> {
        let document = self.geometry.document;
        let editor = document.focused().filter(|&node| {
            crate::text_flow::selectability::editing_host(document, node).is_some()
        })?;
        let fragment = self.geometry.boxes(editor).next()?;
        let mut within = false;
        for around in self.geometry.ancestors(fragment) {
            if around.id == search.scroller.id {
                within = true;
                break;
            }
            if self.opts_out(around.owner) || !self.scrolls_along(around, search.scroller) {
                return None;
            }
        }
        if !within {
            return None;
        }
        self.examine(search, fragment, None)
    }

    fn inside(&self, search: &mut Search<'a>, parent: &'a Fragment, base: Base) -> Option<Anchor> {
        let nodes = &self.geometry.tree.nodes;
        parent
            .children
            .iter()
            .filter_map(|id| nodes.get(id))
            .find_map(|child| self.examine(search, child, base))
    }

    fn examine(
        &self,
        search: &mut Search<'a>,
        fragment: &'a Fragment,
        base: Base,
    ) -> Option<Anchor> {
        match fragment.kind {
            FragmentKind::Marker => return None,
            FragmentKind::Line => return self.inside(search, fragment, base),
            FragmentKind::Group => {
                let inner = base.map(|base| base.offset(fragment.border_box.origin));
                // The bounds of what a group paints have the boxes of all in it.
                if let Some(ink) = fragment.ink_overflow() {
                    let ink = match inner {
                        Some(inner) => Rect {
                            origin: inner.offset(ink.origin),
                            ..ink
                        },
                        None => {
                            let within = Some(search.scroller.id);
                            self.geometry.rect_within(fragment, ink, within)
                        }
                    };
                    // One without a size can be from a transform that gives none.
                    if ink.size.width > 0.0 && !overlaps(search.visible, ink) {
                        debug_assert_eq!(self.inside(search, fragment, inner), None);
                        return None;
                    }
                }
                if matches!(fragment.content, FragmentContent::Late) {
                    self.note_late(search, fragment, inner);
                    return None;
                }
                return self.inside(search, fragment, inner);
            }
            FragmentKind::Text => {
                let rect = self.shown_from(search.scroller, fragment, base);
                let top = match search.text {
                    Some((node, top)) if node == fragment.owner => top,
                    _ => rect.origin.y,
                };
                search.text = Some((fragment.owner, top));
                return (overlaps(search.visible, rect) && self.has_boxes(fragment.owner))
                    .then_some(Anchor {
                        owner: fragment.owner,
                        kind: fragment.kind,
                        top,
                    });
            }
            _ => {}
        }
        let is_flat = fragment.style.properties.transform.is_empty() || !takes_transform(fragment);
        let is_flat =
            is_flat && fragment.sticky.is_none() && fragment.style.properties.perspective.is_none();
        let base = base.filter(|_| is_flat);
        let inner = base.map(|base| match fragment.scroll.as_deref() {
            Some(frame) => base.offset(Point {
                x: -frame.offset.x,
                y: -frame.offset.y,
            }),
            None => base,
        });
        if is_inline_slice(fragment) || self.is_anonymous(fragment) {
            return self.inside(search, fragment, inner);
        }
        let rect = self.shown_from(search.scroller, fragment, base);
        if !overlaps(search.visible, rect)
            || !self.scrolls_along(fragment, search.scroller)
            || self.opts_out(fragment.owner)
            || !self.has_boxes(fragment.owner)
        {
            return None;
        }
        let own = Anchor {
            owner: fragment.owner,
            kind: fragment.kind,
            top: rect.origin.y,
        };
        let visible = search.visible;
        let is_whole = rect.origin.x >= visible.origin.x
            && rect.origin.y >= visible.origin.y
            && rect.max_x() <= visible.max_x()
            && rect.max_y() <= visible.max_y();
        if is_whole {
            return Some(own);
        }
        self.inside(search, fragment, inner).or(Some(own))
    }

    /// Notes a group without what is in it if some of that may show.
    fn note_late(&self, search: &Search<'a>, group: &Fragment, base: Base) {
        let shown = base.zip(group.ink_overflow()).map(|(base, ink)| Rect {
            origin: base.offset(ink.origin),
            size: ink.size,
        });
        if shown.is_none_or(|shown| overlaps(search.visible, shown)) {
            self.geometry.index.missing.group(group.id);
        }
    }

    /// The border box where it shows in the scroller, and down to the end of
    /// what overflows it if it does not clip that.
    fn shown_from(&self, scroller: &Fragment, fragment: &Fragment, base: Base) -> Rect {
        match base {
            Some(base) => Rect {
                origin: base.offset(fragment.border_box.origin),
                size: extent(fragment).size,
            },
            None => self.shown(scroller, fragment),
        }
    }

    fn shown(&self, scroller: &Fragment, fragment: &Fragment) -> Rect {
        self.geometry
            .rect_within(fragment, extent(fragment), Some(scroller.id))
    }

    fn is_anonymous(&self, fragment: &Fragment) -> bool {
        self.anonymous.contains(&fragment.id)
            || fragment.kind == FragmentKind::Box
                && self
                    .geometry
                    .ancestors(fragment)
                    .find(|around| around.kind != FragmentKind::Group)
                    .is_some_and(|around| around.owner == fragment.owner)
    }

    fn scrolls_along(&self, fragment: &Fragment, scroller: &Fragment) -> bool {
        if fragment.sticky.is_some() {
            return false;
        }
        let nodes = &self.geometry.tree.nodes;
        let block = fragment.containing_block;
        match fragment.style.stacking.position {
            PositionKind::Fixed if block == Some(self.geometry.tree.root) => false,
            PositionKind::Fixed | PositionKind::Absolute => {
                std::iter::successors(block, |id| nodes.get(id)?.parent).any(|id| id == scroller.id)
            }
            _ => true,
        }
    }

    fn find(&self, anchor: Anchor) -> Option<&'a Fragment> {
        let of_anchor =
            |fragment: &&Fragment| fragment.owner == anchor.owner && fragment.kind == anchor.kind;
        if !matches!(
            anchor.kind,
            FragmentKind::Text | FragmentKind::Before | FragmentKind::After
        ) {
            return self.geometry.boxes(anchor.owner).find(of_anchor);
        }
        let document = self.geometry.document;
        // A node that is gone has no box around it to look in.
        if !document.is_connected(anchor.owner) {
            return None;
        }
        let boxes = std::iter::successors(Some(anchor.owner), |&node| document.flat_parent(node))
            // The text in an inline box is beside it in the line.
            .find_map(|node| {
                self.geometry
                    .boxes(node)
                    .find(|part| !is_inline_slice(part))
            })
            .unwrap_or_else(|| self.geometry.viewport());
        let nodes = &self.geometry.tree.nodes;
        let mut pending = vec![boxes];
        while let Some(fragment) = pending.pop() {
            if of_anchor(&fragment) {
                return Some(fragment);
            }
            let children = fragment.children.iter().rev();
            pending.extend(children.filter_map(|id| nodes.get(id)));
        }
        None
    }
}

fn extent(fragment: &Fragment) -> Rect {
    let mut rect = fragment.border_box;
    let clips = fragment
        .scroll
        .as_deref()
        .is_some_and(|frame| frame.clip_x || frame.clip_y);
    if !clips && matches!(fragment.kind, FragmentKind::Box) {
        let end = fragment.scrollable_overflow.max_y();
        rect.size.height = rect.size.height.max(end - rect.origin.y);
    }
    rect
}

fn overlaps(visible: Rect, rect: Rect) -> bool {
    rect.size.width > 0.0
        && rect.size.height > 0.0
        && rect.origin.x < visible.max_x()
        && visible.origin.x < rect.max_x()
        && rect.origin.y < visible.max_y()
        && visible.origin.y < rect.max_y()
}
