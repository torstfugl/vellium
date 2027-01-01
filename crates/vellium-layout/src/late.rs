// SPDX-License-Identifier: MIT
//! Fragments that are made late. Layout places everything, but the segments of
//! a long stack get what is in them only once something needs it: paint, for
//! what is in reach of the screen, a query, a selection, or a pause. Until then
//! their groups are empty, with their place and with bounds around what they
//! will paint.
//!
//! What reads fragments looks them up by group or by node, and where it comes
//! upon something that is late it notes that as [`Missing`]. The engine then
//! makes it and asks again, so no reader has to know beforehand what it needs.
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};

use rustc_hash::{FxHashMap, FxHashSet};
use style::{properties::ComputedValues, selector_parser::PseudoElement};
use vellium_assets::ImageCatalog;
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_types::{
    NodeId, Point, Rect,
    fragment::{BorderStyle, FragmentId, FragmentKind, FragmentTree, PositionKind},
};

use crate::{
    Css, Id,
    boxes::Principals,
    controls::Kind,
    fragments::{Output, edges, inset},
    inline::Inline,
    paint,
    reach::scrolls,
    text_flow::union,
    tree::{BoxNode, BoxTree, Boxes, Content, Emission, Replacement},
};

/// What a reader came upon that can be late.
#[derive(Debug, Default)]
pub(crate) struct Missing {
    /// Whether anything is late. Nothing is noted otherwise.
    on: Cell<bool>,
    nodes: RefCell<Vec<NodeId>>,
    groups: RefCell<Vec<FragmentId>>,
}

impl Missing {
    /// A node that has no box or text, or whose fragments are late.
    pub fn node(&self, node: NodeId) {
        if self.on.get() {
            self.nodes.borrow_mut().push(node);
        }
    }

    /// Starts to note what readers come upon, or stops.
    pub fn watch(&self, on: bool) {
        self.on.set(on);
    }

    pub fn group(&self, id: FragmentId) {
        self.groups.borrow_mut().push(id);
    }

    pub fn take(&self) -> Wanted {
        Wanted {
            nodes: self.nodes.take(),
            groups: self.groups.take(),
            ..Wanted::default()
        }
    }
}

/// What must not be late after the next update.
#[derive(Debug, Default)]
pub(crate) struct Wanted {
    pub nodes: Vec<NodeId>,
    pub groups: Vec<FragmentId>,
    /// The elements that were scrolled, whose boxes have to tell how far.
    pub scrolled: Vec<NodeId>,
    pub all: bool,
}

/// The groups without what is in them. Segments inside of them have none.
#[derive(Debug, Default)]
pub(crate) struct Late(BTreeMap<FragmentId, Id>);

impl Late {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn insert(&mut self, group: FragmentId, segment: Id) {
        self.0.insert(group, segment);
    }

    pub fn remove(&mut self, group: FragmentId) {
        self.0.remove(&group);
    }

    pub fn contains(&self, group: FragmentId) -> bool {
        self.0.contains_key(&group)
    }

    /// The one that was made first, which mostly is the one furthest up.
    pub fn first(&self) -> Option<FragmentId> {
        self.0.keys().next().copied()
    }
}

/// The segments around the box of a node, up to the outermost one that is late.
/// Empty if the node has what it can have. Nothing is late but the boxes of
/// elements in a segment with all that is in them, so the nearest box counts.
pub(crate) fn segments_around(
    document: &Document,
    boxes: &Boxes,
    principals: &Principals,
    node: NodeId,
) -> Vec<Id> {
    let mut segments = all_segments_around(document, boxes, principals, node);
    let late = segments.iter().rposition(|&id| boxes[id].emission.waits());
    segments.truncate(late.map_or(0, |last| last + 1));
    segments
}

/// The segments around the box of a node, inner ones first.
fn all_segments_around(
    document: &Document,
    boxes: &Boxes,
    principals: &Principals,
    node: NodeId,
) -> Vec<Id> {
    let around = |&node: &NodeId| {
        document
            .flat_parent(node)
            .or_else(|| document.shadow_host(node))
    };
    let mut nodes = std::iter::successors(Some(node), around);
    let mut next = nodes.find_map(|node| principals.get(&node).copied());
    let mut segments = Vec::new();
    while let Some(id) = next {
        if matches!(boxes[id].content, Content::Segment(_)) {
            segments.push(id);
        }
        next = boxes.layout_parent(id);
    }
    segments
}

/// How many scrollports from the screen a group is that can wait again. Paint goes one
/// further than what shows, and more while it scrolls.
const NEAR: f32 = 2.5;

/// Decides which segments the next emission leaves for later.
pub(crate) struct Planner<'a, 'b> {
    pub tree: &'a mut BoxTree<'b>,
    /// Those of the last update.
    pub fragments: &'a FragmentTree,
    pub principals: &'a Principals,
    /// See [`Wanted::scrolled`].
    pub scrolled: &'a [NodeId],
    pub margins: Margins<'a>,
}

/// How far what elements draw goes past their boxes.
pub(crate) struct Margins<'a> {
    document: &'a Document,
    cascade: &'a Cascade<'a>,
    images: &'a mut ImageCatalog,
    /// By style, which the box or the document keeps, and whether it is that of
    /// an inline box. `None` if there is no telling.
    known: FxHashMap<(*const ComputedValues, bool), Option<f32>>,
}

impl<'a> Margins<'a> {
    pub fn new(
        document: &'a Document,
        cascade: &'a Cascade<'a>,
        images: &'a mut ImageCatalog,
    ) -> Self {
        Self {
            document,
            cascade,
            images,
            known: FxHashMap::default(),
        }
    }

    fn is_animated(&self, owner: NodeId) -> bool {
        self.document.has_animations()
            && [
                None,
                Some(PseudoElement::Before),
                Some(PseudoElement::After),
            ]
            .into_iter()
            .any(|pseudo| {
                let set = self.document.with_animation_set(owner, pseudo, |_| ());
                set.is_some()
            })
    }

    /// The margin of a box. That of an inline box is around the line it is on,
    /// and so has its padding and borders.
    fn of(&mut self, css: &Css, is_inline: bool) -> Option<f32> {
        let key = (&raw const **css, is_inline);
        if let Some(known) = self.known.get(&key) {
            return *known;
        }
        let margin = self.find(css, is_inline);
        self.known.insert(key, margin);
        margin
    }

    fn find(&mut self, css: &Css, is_inline: bool) -> Option<f32> {
        let resources = self.cascade.resources();
        let style = paint::project(
            css,
            resources,
            self.images,
            paint::BoxSizes::default(),
            paint::Referred::default(),
        );
        let text = paint::text(css);
        let moves = &style.properties;
        let is_still = moves.transform.is_empty()
            && moves.perspective.is_none()
            && !moves.preserve_3d
            // Those of a `url()` are only known when the box is painted.
            && css.get_effects().filter.0.is_empty()
            && moves.backdrop_filters.is_empty()
            && style.stacking.position != PositionKind::Fixed
            && !css.writing_mode.is_vertical();
        let padding = css.get_padding();
        let edges = if !is_inline {
            0.0
        } else if padding.padding_top.0.has_percentage()
            || padding.padding_bottom.0.has_percentage()
        {
            return None;
        } else {
            let [top, bottom] = paint::vertical_edges(css, 0.0);
            top.max(bottom)
        };
        let outline = style.box_paint.outline;
        let outline = match outline.side.style {
            BorderStyle::None => 0.0,
            _ => (outline.width + outline.offset).max(0.0),
        };
        let shadows = style.art.box_shadows.iter().filter(|shadow| !shadow.inset);
        let shadows = shadows.chain(&text.art.text_shadows).map(|shadow| {
            let moved = shadow.offset.x.abs().max(shadow.offset.y.abs());
            shadow.spread.max(0.0) + 2.0 * shadow.blur + moved
        });
        is_still.then(|| edges + shadows.fold(outline, f32::max))
    }

    /// How far the text and the inline boxes of a paragraph go past its lines.
    fn of_lines(&mut self, tree: &BoxTree<'_>, id: Id) -> Option<f32> {
        let node = &tree[id];
        let Content::Inline(inline) = &node.content else {
            return Some(0.0);
        };
        // Shadows of the text come from the box around it too.
        let mut by = match &node.css {
            Some(css) => self.of(css, false)?,
            None => 0.0,
        };
        // They take the boxes on their lines along.
        let is_edge = |&id: &Id| {
            matches!(
                tree[id].content,
                Content::InlineEdge(_) | Content::InlineMark(_)
            )
        };
        if !inline.relatives.is_empty() && !node.children.iter().all(is_edge) {
            return None;
        }
        for relative in &inline.relatives {
            by += relative.offset.x.abs().max(relative.offset.y.abs());
        }
        let children = node.children.iter().map(|&id| &tree[id]);
        let children = children.filter_map(|child| Some((child.owner, child.css.as_ref()?)));
        let mut last = node.owner;
        for (owner, css) in inline.styles().chain(children) {
            if owner == last || owner == node.owner {
                continue;
            }
            last = owner;
            if self.is_animated(owner) {
                return None;
            }
            by = by.max(self.of(css, true)?);
            // Those around it have no text of their own to go by.
            let mut around = self.document.flat_parent(owner);
            while let Some(outer) = around.filter(|&outer| outer != node.owner) {
                if self.is_animated(outer) {
                    return None;
                }
                if let Some(css) = self.document.computed_style(outer) {
                    by = by.max(self.of(&css, true)?);
                }
                around = self.document.flat_parent(outer);
            }
        }
        Some(by)
    }
}

impl Planner<'_, '_> {
    /// Marks the segments among those that the emission visits.
    pub fn plan(mut self, root: Id, out: &mut Output, wanted: &Wanted) {
        for id in &self.tree.boxes.dropped {
            out.late.remove(*id);
        }
        let mut open = FxHashSet::default();
        for &node in &wanted.nodes {
            let segments = all_segments_around(
                self.margins.document,
                &self.tree.boxes,
                self.principals,
                node,
            );
            for &segment in &segments {
                if let Content::Segment(data) = &mut self.tree[segment].content {
                    data.asked = true;
                }
            }
            open.extend(segments);
        }
        let closes = !wanted.all && self.tree.leaves_late && out.has_no_highlights();
        let late = &out.late;
        open.extend(wanted.groups.iter().filter_map(|id| late.0.get(id)));
        if wanted.all {
            open.extend(late.0.values());
        }
        for &id in &open {
            if self.tree[id].emission.late {
                self.tree.boxes.touch(id);
            }
        }
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            let node = &self.tree[id];
            let is_segment = matches!(node.content, Content::Segment(_));
            if is_segment && closes && !open.contains(&id) && self.can_close(id) {
                self.close(id, out);
            }
            if is_segment && self.tree[id].emission.waits() {
                let node = &self.tree[id];
                // Only the part of a large one that changed is looked at again.
                let is_split = node.emission.late && self.holds_segments(id);
                let can_wait = !(wanted.all || is_split || open.contains(&id));
                if can_wait && !self.is_shown(id) && self.ink_of(id).is_some() {
                    self.tree[id].emission.late = true;
                    continue;
                }
                let emission = &mut self.tree[id].emission;
                emission.late = false;
                emission.stale = true;
            }
            pending.extend(self.tree.to_visit(id));
        }
    }

    /// Whether most of what is in a segment changed that nobody looks at, so that it
    /// can wait again instead of being made anew.
    fn can_close(&mut self, id: Id) -> bool {
        let node = &self.tree[id];
        let Content::Segment(data) = &node.content else {
            return false;
        };
        if data.asked || node.emission.late || !node.emission.touched || self.holds_segments(id) {
            return false;
        }
        let is_touched = |id: &&Id| self.tree[**id].emission.touched;
        if 2 * node.children.iter().filter(is_touched).count() < node.children.len() {
            return false;
        }
        // The items of a new segment can have the fragments that they had in another.
        let own = |id: &Id| self.tree[*id].emission.fragment;
        let known = own(&id).or_else(|| node.children.iter().find_map(own));
        if known.is_none_or(|known| self.is_near(known)) {
            return false;
        }
        let (mut stale, mut changed, mut count) = (0, 0, 0);
        let mut pending = node.children.clone();
        while let Some(id) = pending.pop() {
            let node = &self.tree[id];
            let emission = &node.emission;
            stale += usize::from(emission.stale);
            changed += usize::from(emission.stale || emission.recolored);
            count += 1;
            let moves =
                matches!(&node.content, Content::Inline(text) if !text.relatives.is_empty());
            if moves
                || !node.hoisted.is_empty()
                || !self.tree.is_plain(node)
                || self.margins.is_animated(node.owner)
            {
                return false;
            }
            if let Some(css) = &node.css
                && self.margins.of(css, false).is_none()
            {
                return false;
            }
            pending.extend_from_slice(&self.tree[id].children);
        }
        // A fragment that only gets other colors is kept with less work than a new one.
        2 * changed > count && 8 * stale > count
    }

    /// Whether a fragment is on the screen or so close that a frame can show it soon. One
    /// that is not known yet is as well.
    fn is_near(&self, id: FragmentId) -> bool {
        let nodes = &self.fragments.nodes;
        let Some(fragment) = nodes.get(&id) else {
            return true;
        };
        let mut rect = fragment.border_box;
        let mut parent = fragment.parent;
        while let Some(around) = parent.and_then(|id| nodes.get(&id)) {
            if around.kind == FragmentKind::Group {
                rect.origin = around.border_box.origin.offset(rect.origin);
            }
            if let Some(frame) = &around.scroll {
                rect.origin.x -= frame.offset.x;
                rect.origin.y -= frame.offset.y;
                let port = frame.scrollport;
                let [x, y] = [port.size.width, port.size.height].map(|size| NEAR * size);
                let is_near = rect.max_x() > port.origin.x - x
                    && rect.origin.x < port.max_x() + x
                    && rect.max_y() > port.origin.y - y
                    && rect.origin.y < port.max_y() + y;
                if !is_near {
                    return false;
                }
            }
            parent = around.parent;
        }
        true
    }

    /// Whether a frame at rest paints a segment where the layout put it. It would only
    /// find that out from paint otherwise, which then has to start again.
    fn is_shown(&self, id: Id) -> bool {
        let mut rect = Rect::default();
        let size = self.tree[id].layout.size;
        (rect.size.width, rect.size.height) = (size.width, size.height);
        let mut next = Some(id);
        while let Some(id) = next {
            let node = &self.tree[id];
            let (at, size) = (node.layout.location, node.layout.size);
            if scrolls(&node.style) || node.kind == FragmentKind::Viewport {
                let fragment = node.emission.fragment;
                let fragment = fragment.and_then(|id| self.fragments.nodes.get(&id));
                let frame = fragment.and_then(|fragment| fragment.scroll.as_deref());
                let offset = frame.map_or_else(Point::default, |frame| frame.offset);
                rect.origin.x -= offset.x;
                rect.origin.y -= offset.y;
                let is_shown = rect.max_x() > -size.width
                    && rect.origin.x < 2.0 * size.width
                    && rect.max_y() > -size.height
                    && rect.origin.y < 2.0 * size.height;
                if !is_shown {
                    return false;
                }
            }
            rect.origin = rect.origin.offset(Point { x: at.x, y: at.y });
            next = self.tree.boxes.layout_parent(id);
        }
        true
    }

    /// Takes the fragments away that are in a segment. They get other ids when they are
    /// made again.
    fn close(&mut self, id: Id, out: &mut Output) {
        let mut pending = self.tree[id].children.clone();
        while let Some(id) = pending.pop() {
            let node = &mut self.tree[id];
            out.retire(node, self.fragments, true);
            if let Content::Inline(inline) = &mut node.content {
                inline.flow = None;
                inline.placed.clear();
                inline.tops = Box::default();
            }
            node.emission = Emission {
                stale: true,
                ..Emission::default()
            };
            pending.extend_from_slice(&node.children);
        }
        self.tree[id].emission.late = true;
        self.tree.counts.groups_closed += 1;
    }

    fn holds_segments(&self, id: Id) -> bool {
        let first = self.tree[id].children.first();
        first.is_some_and(|&first| self.tree.is_segment(first))
    }

    /// Bounds around all that a segment will paint, in its own space. `None` if
    /// it cannot be late.
    fn ink_of(&mut self, id: Id) -> Option<Rect> {
        let node = &self.tree[id];
        if node.emission.fragment.is_some() && !node.emission.late {
            return None;
        }
        if let Content::Segment(data) = &node.content
            && let Some(ink) = data.ink
            && !node.emission.touched
        {
            return ink;
        }
        let ink = self.join_ink(id);
        let node = &mut self.tree[id];
        if let Content::Segment(data) = &mut node.content {
            data.ink = Some(ink);
        }
        node.emission.untouch();
        ink
    }

    fn join_ink(&mut self, id: Id) -> Option<Rect> {
        let mut ink: Option<Rect> = None;
        for index in 0..self.tree[id].children.len() {
            let item = self.tree[id].children[index];
            let inner = if self.tree.is_segment(item) {
                let mut inner = self.ink_of(item)?;
                let at = self.tree[item].layout.location;
                inner.origin = inner.origin.offset(Point { x: at.x, y: at.y });
                inner
            } else {
                // A node is late if the box around it is.
                if self.principals.get(&self.tree[item].owner) != Some(&item) {
                    return None;
                }
                self.ink_below(item)?
            };
            ink = Some(ink.map_or(inner, |ink| union(ink, inner)));
        }
        ink
    }

    /// Bounds around what an item and all in it paint, in the space of its
    /// segment, if nothing but paint and queries needs any of that.
    fn ink_below(&mut self, item: Id) -> Option<Rect> {
        let mut ink: Option<Rect> = None;
        let mut add = |rect: Rect, by: f32| {
            let rect = grow(rect, by);
            ink = Some(ink.map_or(rect, |ink| union(ink, rect)));
        };
        // Where the boxes are that others in the item can be placed from.
        let mut places = Vec::new();
        let mut pending = vec![(item, Point::default())];
        while let Some((id, from)) = pending.pop() {
            let node = &mut self.tree[id];
            if node.emission.context.is_some() || node.emission.fragment.is_some() {
                return None;
            }
            // The next change in it has to come through to here again.
            node.emission.untouch();
            let node = &self.tree[id];
            let from = match node.containing {
                Some(block) => places.iter().find(|(id, _)| *id == block)?.1,
                None => from,
            };
            let at = Point {
                x: from.x + node.layout.location.x,
                y: from.y + node.layout.location.y,
            };
            let is_known = self.tree.is_plain(node)
                && !(scrolls(&node.style) && self.scrolled.contains(&node.owner))
                && !self.margins.is_animated(node.owner);
            if !is_known {
                return None;
            }
            places.push((id, at));
            match &node.content {
                // The line has them.
                Content::InlineEdge(_) | Content::InlineMark(_) => {}
                Content::Inline(inline) => {
                    let by = self.margins.of_lines(self.tree, id)?;
                    lines(inline, at, |line, room| add(line, by + room));
                }
                _ => {
                    let size = node.layout.size;
                    let rect = Rect::new(at.x, at.y, size.width, size.height);
                    let port = inset(rect, edges(node.layout.border)).origin;
                    let over = node.scrolled_overflow();
                    add(
                        Rect::new(
                            port.x + over.left,
                            port.y + over.top,
                            over.right - over.left,
                            over.bottom - over.top,
                        ),
                        0.0,
                    );
                    let by = match &node.css {
                        Some(css) => self.margins.of(css, false)?,
                        None => 0.0,
                    };
                    // Drawn parts can reach a pixel out of their box.
                    add(rect, by + 1.0);
                }
            }
            let children = self.tree.split_children(id).0.iter();
            let children = children.chain(self.tree.layout_children(id));
            pending.extend(children.map(|&child| (child, at)));
        }
        ink
    }
}

fn grow(rect: Rect, by: f32) -> Rect {
    Rect::new(
        rect.origin.x - by,
        rect.origin.y - by,
        rect.size.width + 2.0 * by,
        rect.size.height + 2.0 * by,
    )
}

/// Gives the lines of a paragraph at `origin`, each with how far its glyphs can
/// leave it. Paint allows them the same.
fn lines(inline: &Inline, origin: Point, mut add: impl FnMut(Rect, f32)) {
    let Some(layout) = &inline.layout else {
        return;
    };
    for line in layout.lines() {
        let metrics = line.metrics();
        let start = metrics.inline_min_coord + metrics.offset;
        let end = start + line.justified_advance();
        let left = metrics.inline_min_coord.min(start).min(end);
        let right = metrics.inline_max_coord.max(start).max(end);
        let top = metrics.block_min_coord.min(metrics.content_block_min_coord);
        let bottom = metrics.block_max_coord.max(metrics.content_block_max_coord);
        let height = (bottom - top).max(metrics.line_height).max(16.0);
        let rect = Rect::new(origin.x + left, origin.y + top, right - left, bottom - top);
        add(rect, 4.0 * height + 1.0);
    }
}

impl Emission {
    /// Whether nothing in a segment has fragments yet, or had to have any.
    pub fn waits(&self) -> bool {
        self.late || self.fragment.is_none()
    }

    fn untouch(&mut self) {
        self.touched = false;
        self.below = Default::default();
    }
}

impl BoxTree<'_> {
    /// Whether the fragments of a box may be left for later.
    pub fn can_wait(&self, id: Id) -> bool {
        let mut around = std::iter::successors(Some(id), |&id| self.boxes.layout_parent(id));
        self.leaves_late
            && around
                .find(|&id| self.is_segment(id) || !self.is_plain(&self[id]))
                .is_some_and(|id| self.is_segment(id))
    }

    /// Whether nothing but paint and queries needs the fragments of a box, as far
    /// as the box tells.
    fn is_plain(&self, node: &BoxNode) -> bool {
        let content = match &node.content {
            Content::Container | Content::Segment(_) => true,
            Content::InlineEdge(_) | Content::InlineMark(_) => true,
            Content::Table(_) | Content::Part(_) | Content::Column(_) | Content::Captioned => true,
            // Typing and lists of options need theirs.
            Content::Control(control) => matches!(control.kind, Kind::Checkbox | Kind::Radio),
            Content::Inline(inline) => inline.edit.is_none(),
            Content::Replaced(replaced) => matches!(
                replaced.1,
                Replacement::Image(_)
                    | Replacement::BrokenImage
                    | Replacement::EmptyImage
                    | Replacement::Marker(..)
            ),
        };
        content
            && matches!(
                node.kind,
                FragmentKind::Box
                    | FragmentKind::Line
                    | FragmentKind::Before
                    | FragmentKind::After
                    | FragmentKind::Marker
                    | FragmentKind::Replaced
            )
            && node.style.position != taffy::Position::Fixed
            && !node.in_top_layer
            && node.anchored.is_none()
            && node.movers.is_empty()
            && node.clamps.is_none()
    }

    /// What the emission goes into below a box that it visits. The list of a box
    /// can still name one that is gone, whose id another box has by now.
    pub fn to_visit(&self, id: Id) -> impl DoubleEndedIterator<Item = Id> + '_ {
        let emission = &self[id].emission;
        let is_new = match self[id].content {
            Content::Segment(_) => emission.stale,
            _ => emission.context.is_none(),
        };
        let (first, listed) = if is_new {
            (self.split_children(id).0, self.layout_children(id))
        } else {
            (&[][..], &emission.below[..])
        };
        let is_below = move |&child: &Id| {
            self.boxes.get(child).is_some() && self.boxes.layout_parent(child) == Some(id)
        };
        first.iter().chain(listed).copied().filter(is_below)
    }
}
