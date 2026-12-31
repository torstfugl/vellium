// SPDX-License-Identifier: MIT
//! The document-thread mirror and the geometry consumed by paint.
//!
//! Fragment geometry is in unscrolled document CSS pixels before CSS transforms,
//! relative to the nearest group fragment above it, or to the document where
//! there is none. [`FragmentTree::origin`] gives the offset to add.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use rustc_hash::FxHashMap;

use crate::journal::{ElementState, ListenerFlags};
use crate::pages::Pages;
use crate::render::{FontInstanceId, ImageKey};
use crate::{NodeId, Point, Rect, Size};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AtomId(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeKind {
    Document,
    Doctype,
    Fragment,
    Comment,
    Element,
    Text,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Name {
    pub namespace: Option<AtomId>,
    pub local: AtomId,
    pub prefix: Option<AtomId>,
}

/// The name references a kind-2 or kind-5 journal atom. A kind-5 atom carries
/// the namespace URI, a NUL separator and the qualified name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttrRef<'a> {
    pub name: AtomId,
    pub value: &'a [u16],
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Links {
    /// The parent in an event path: a slotted node's assigned slot, a shadow
    /// root's host, and otherwise the DOM parent. Hit targets and listener
    /// flags follow it across shadow boundaries.
    pub parent: Option<NodeId>,
    pub first: Option<NodeId>,
    pub last: Option<NodeId>,
    pub prev: Option<NodeId>,
    pub next: Option<NodeId>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Dirty(pub u8);

impl Dirty {
    pub const STYLE: Self = Self(1);
    pub const LAYOUT: Self = Self(2);
    pub const PAINT: Self = Self(4);
    pub const ACCESSIBILITY: Self = Self(8);
}

/// Attribute values and atom text retain the original UTF-16 code units.
#[derive(Debug)]
pub struct NodeRead<'a> {
    pub kind: NodeKind,
    pub links: Links,
    pub name: Option<Name>,
    pub attrs: Vec<AttrRef<'a>>,
    pub text: Option<&'a [u16]>,
    pub state: ElementState,
    pub own: Dirty,
    pub descendants: Dirty,
    pub listeners: ListenerFlags,
}

pub trait MirrorRead {
    fn document(&self) -> NodeId;
    fn node(&self, id: NodeId) -> Option<NodeRead<'_>>;
    fn atom(&self, id: AtomId) -> Option<&[u16]>;

    fn window_listeners(&self) -> ListenerFlags {
        ListenerFlags::default()
    }

    fn kind(&self, id: NodeId) -> Option<NodeKind> {
        self.node(id).map(|node| node.kind)
    }

    /// `Links::parent` without reading the rest of the node.
    fn event_parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.links.parent
    }

    /// The listeners on the node itself.
    fn node_listeners(&self, id: NodeId) -> ListenerFlags {
        self.node(id).map(|node| node.listeners).unwrap_or_default()
    }

    /// A hit region includes blocking listeners up through Document and Window.
    fn effective_listeners(&self, target: NodeId) -> ListenerFlags {
        let mut flags = self.window_listeners().bits();
        let mut cursor = Some(target);
        while let Some(node) = cursor.and_then(|id| self.node(id)) {
            flags |= node.listeners.bits();
            cursor = node.links.parent;
        }
        ListenerFlags::from_bits(flags).expect("valid flags composed from live nodes")
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FragmentId(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edges<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FragmentKind {
    Viewport,
    Box,
    Line,
    Text,
    Before,
    After,
    Marker,
    /// A `::first-letter` that is a box of its own, as one that floats is. The
    /// text in it is a part of a text node.
    FirstLetter,
    /// The `::backdrop` of an element in the top layer, which is right below it
    /// there but in its fragment here.
    Backdrop,
    Replaced,
    EmbeddedDocument,
    /// A run of the children of a long block stack, owned by the stack's
    /// element. Its border box is in its parent's space and the fragments
    /// below it are in its own, so a group that moves leaves them as they
    /// are. It paints nothing, is never hit, and is no stacking context,
    /// containing block or clip. Its ink overflow bounds what the fragments
    /// below it paint (see [`Fragment::ink_overflow`]).
    Group,
}

impl FragmentKind {
    pub fn is_replaced(self) -> bool {
        matches!(self, Self::Replaced | Self::EmbeddedDocument)
    }
}

/// Insertion caret emitted by layout. The edit revision restarts blinking even
/// when an edit leaves the focus at the same UTF-16 offset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InsertionCaret {
    pub fragment: FragmentId,
    pub host: NodeId,
    pub focus: (NodeId, u32),
    pub upstream: bool,
    pub edit_revision: u64,
}

#[derive(Clone, Debug)]
pub struct FragmentTree {
    pub root: FragmentId,
    /// Candidate window anchor for the focused editing target.
    pub ime_area: Option<Rect>,
    pub caret: Option<InsertionCaret>,
    pub nodes: Fragments,
    /// A process-wide value that changes whenever the engine changes the
    /// tree in any way other than `scroll_revision` describes, so a painter
    /// can reuse what it built from a tree of the same generation once it has
    /// applied the scroll offsets. Zero means unknown, and a painter builds
    /// again.
    pub generation: u64,
    /// Changes when only scroll offsets, and the IME area they move, change
    /// within one `generation`, so a painter can move the scroll nodes of what
    /// it built instead of building again.
    pub scroll_revision: u64,
}

impl FragmentTree {
    /// Where the space of a fragment's own geometry starts in the document:
    /// the origins of the groups above it, added from the root down. Every
    /// reader resolves through this, so all of them get the same `f32`.
    pub fn origin(&self, id: FragmentId) -> Point {
        self.group_origin(id).unwrap_or_default()
    }

    /// [`Self::origin`] for many fragments, with those of the boxes around the
    /// last ones in `known`.
    pub fn origin_among(
        &self,
        fragment: &Fragment,
        known: &mut FxHashMap<FragmentId, Point>,
    ) -> Point {
        let Some(around) = fragment.parent.and_then(|id| self.nodes.get(&id)) else {
            return Point::default();
        };
        if let Some(origin) = known.get(&around.id) {
            return *origin;
        }
        let mut origin = self.origin_among(around, known);
        // There are many lines, with few fragments on each.
        if around.kind == FragmentKind::Line {
            return origin;
        }
        if around.kind == FragmentKind::Group {
            origin = Self::inside(origin, around);
        }
        known.insert(around.id, origin);
        origin
    }

    /// A rectangle in the space of fragment `id`, in the document's.
    pub fn resolve(&self, id: FragmentId, rect: Rect) -> Rect {
        match self.group_origin(id) {
            Some(origin) => Rect {
                origin: origin.offset(rect.origin),
                size: rect.size,
            },
            None => rect,
        }
    }

    /// The origin of the space inside `group`, given the origin of the space
    /// it is in. A walk from the root uses this to get what
    /// [`Self::origin`] gives.
    pub fn inside(outer: Point, group: &Fragment) -> Point {
        outer.offset(group.border_box.origin)
    }

    fn group_origin(&self, id: FragmentId) -> Option<Point> {
        let mut parent = self.nodes.get(&id)?.parent;
        while let Some(fragment) = parent.and_then(|id| self.nodes.get(&id)) {
            if fragment.kind == FragmentKind::Group {
                return Some(Self::inside(self.origin(fragment.id), fragment));
            }
            parent = fragment.parent;
        }
        None
    }
}

/// Fragments by id. A clone shares the fragments, and a change copies the one
/// it changes, so a reader can tell what stayed the same by comparing pointers.
/// Layout and paint look fragments up all the time and seldom go through all.
#[derive(Debug)]
pub struct Fragments {
    nodes: Pages<Arc<Fragment>>,
    /// The latest ids to change, oldest first. An id can be here twice.
    changed: Vec<FragmentId>,
    /// How many changes came before those.
    dropped: usize,
    /// No two logs in the process have the same number.
    log: u64,
    /// A process-wide value that changes with what hit regions take from the
    /// DOM apart from the fragments: the listeners and the event parents of
    /// its nodes. `None` if nobody keeps track of them.
    pub event_paths: Option<u64>,
}

/// How many values a list or a map keeps room for though it has less.
pub const KEPT_ROOM: usize = 4096;

/// Gives back the room of a map that lost most of what it had, such as that of a
/// long page after another took its place. It is called for each removal, so it
/// waits until few are left to move.
pub fn shrink_emptied<K: Eq + std::hash::Hash, V>(map: &mut FxHashMap<K, V>) {
    if map.capacity() > KEPT_ROOM && map.len() < map.capacity() / 64 {
        map.shrink_to(2 * map.len());
    }
}

/// How far a reader of [`Fragments`] has followed the changes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FragmentsSeen {
    log: u64,
    changes: usize,
}

impl Default for Fragments {
    fn default() -> Self {
        Pages::default().into()
    }
}

impl Clone for Fragments {
    fn clone(&self) -> Self {
        self.nodes.clone().into()
    }
}

impl From<Pages<Arc<Fragment>>> for Fragments {
    fn from(nodes: Pages<Arc<Fragment>>) -> Self {
        Self {
            nodes,
            changed: Vec::new(),
            dropped: 0,
            log: Self::next_log(),
            event_paths: None,
        }
    }
}

impl Fragments {
    fn next_log() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn change(&mut self, id: FragmentId) {
        // A reader further behind than this compares all of the document. The
        // half that stays has room for a change to every fragment.
        if self.changed.len() > (2 * self.nodes.len()).max(256) {
            let older = self.changed.len().div_ceil(2);
            self.changed.drain(..older);
            self.dropped += older;
            if self.changed.capacity() > 4 * self.changed.len() + 256 {
                self.changed.shrink_to(2 * self.changed.len());
            }
        }
        self.changed.push(id);
    }

    pub fn seen(&self) -> FragmentsSeen {
        FragmentsSeen {
            log: self.log,
            changes: self.dropped + self.changed.len(),
        }
    }

    /// The fragments added, changed or removed since a reader saw these.
    /// `None` if that is no longer known, or if it saw other fragments.
    pub fn changes_since(&self, seen: FragmentsSeen) -> Option<&[FragmentId]> {
        let kept = seen.changes.checked_sub(self.dropped)?;
        (seen.log == self.log).then(|| &self.changed[kept..])
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn contains_key(&self, id: &FragmentId) -> bool {
        self.nodes.get(id.0).is_some()
    }

    pub fn get(&self, id: &FragmentId) -> Option<&Fragment> {
        self.nodes.get(id.0).map(Arc::as_ref)
    }

    pub fn get_shared(&self, id: &FragmentId) -> Option<&Arc<Fragment>> {
        self.nodes.get(id.0)
    }

    pub fn get_mut(&mut self, id: &FragmentId) -> Option<&mut Fragment> {
        self.change(*id);
        self.nodes.get_mut(id.0).map(Arc::make_mut)
    }

    pub fn insert(&mut self, id: FragmentId, fragment: Fragment) {
        self.change(id);
        // One that nobody else has makes room for the new one.
        match self.nodes.get_mut(id.0).and_then(Arc::get_mut) {
            Some(old) => *old = fragment,
            None => {
                self.nodes.insert(id.0, Arc::new(fragment));
            }
        }
    }

    pub fn remove(&mut self, id: &FragmentId) -> Option<Arc<Fragment>> {
        self.change(*id);
        self.nodes.remove(id.0)
    }

    /// The fragments in the order of their ids.
    pub fn values(&self) -> impl Iterator<Item = &Fragment> {
        self.iter_shared().map(|(_, fragment)| fragment.as_ref())
    }

    /// The fragments in the order of their ids.
    pub fn iter_shared(&self) -> impl Iterator<Item = (FragmentId, &Arc<Fragment>)> {
        self.nodes.iter().map(|(id, node)| (FragmentId(id), node))
    }
}

impl std::ops::Index<&FragmentId> for Fragments {
    type Output = Fragment;
    fn index(&self, id: &FragmentId) -> &Fragment {
        self.get(id).expect("a known fragment")
    }
}

impl FromIterator<(FragmentId, Fragment)> for Fragments {
    fn from_iter<T: IntoIterator<Item = (FragmentId, Fragment)>>(fragments: T) -> Self {
        let mut nodes = Pages::default();
        for (id, fragment) in fragments {
            nodes.insert(id.0, Arc::new(fragment));
        }
        nodes.into()
    }
}

impl<const N: usize> From<[(FragmentId, Fragment); N]> for Fragments {
    fn from(fragments: [(FragmentId, Fragment); N]) -> Self {
        fragments.into_iter().collect()
    }
}

#[derive(Clone, Debug)]
pub struct Fragment {
    pub id: FragmentId,
    pub owner: NodeId,
    pub kind: FragmentKind,
    pub parent: Option<FragmentId>,
    pub containing_block: Option<FragmentId>,
    /// Children in tree order before paint applies CSS stacking rules.
    pub children: Box<[FragmentId]>,
    pub border_box: Rect,
    pub padding: Edges<f32>,
    pub border: Edges<f32>,
    /// The used margins around the border box. They are not part of the box
    /// and nothing paints in them; consumers that show the CSS box model,
    /// such as the layout overlay, read them here.
    ///
    /// Cost: 16 bytes in every fragment, here and again in the paint input,
    /// whether or not an overlay is on. Against a fragment's roughly 1.2 KiB
    /// (this struct 320 bytes, the paint input 280, its `PaintValues` 592) that
    /// is about 2.7%, or 320 KB for 10,000 fragments. Only the overlay's
    /// hovered element uses them. Dropping the field would need the overlay to
    /// ask layout for one element's margins, which is a seam of its own; until
    /// then `a_fragment_stays_within_its_size_budget` keeps the struct from
    /// growing further without someone noticing.
    pub margin: Edges<f32>,
    pub first_baseline: Option<f32>,
    pub last_baseline: Option<f32>,
    /// A group holds its ink overflow here instead, in its own space, so
    /// that no fragment grows for it. Read it with [`Fragment::ink_overflow`].
    pub scrollable_overflow: Rect,
    pub scroll: Option<Box<ScrollFrame>>,
    pub sticky: Option<Box<StickyConstraints>>,
    pub content: FragmentContent,
    pub style: Arc<PaintValues>,
}

impl Fragment {
    /// This fragment with its geometry moved by `by`, the origin of its
    /// space, as a reader that needs it in the document's sees it.
    pub fn moved(&self, by: Point) -> Fragment {
        let mut fragment = self.clone();
        let at = |rect: &mut Rect| rect.origin = by.offset(rect.origin);
        // A group's ink stays in its own space.
        if self.kind != FragmentKind::Group {
            at(&mut fragment.scrollable_overflow);
        }
        at(&mut fragment.border_box);
        for baseline in [&mut fragment.first_baseline, &mut fragment.last_baseline]
            .into_iter()
            .flatten()
        {
            *baseline += by.y;
        }
        if let Some(scroll) = &mut fragment.scroll {
            at(&mut scroll.scrollport);
            at(&mut scroll.content);
        }
        if let Some(sticky) = &mut fragment.sticky {
            at(&mut sticky.containing_rect);
        }
        if let FragmentContent::Text(runs) = &mut fragment.content {
            for run in runs {
                run.baseline += by.y;
                for glyph in &mut run.glyphs {
                    glyph.position = by.offset(glyph.position);
                }
                for span in &mut run.decoration_spans {
                    span.x = span.x.map(|x| by.x + x);
                    span.y += by.y;
                    for gap in &mut span.gaps {
                        *gap = gap.map(|x| by.x + x);
                    }
                }
            }
        }
        fragment
    }

    /// A group's ink overflow: a rectangle around everything the fragments
    /// below it paint, their shadows, outlines and glyphs included, in the
    /// group's own space, which starts at its border box. `None` for other
    /// fragments, and for a group with a transform, filter, backdrop filter
    /// or fixed box below it, whose ink has no bounds, so that a reader never
    /// culls it.
    pub fn ink_overflow(&self) -> Option<Rect> {
        let ink = self.scrollable_overflow;
        (self.kind == FragmentKind::Group
            && ink.size.width.is_finite()
            && ink.size.height.is_finite())
        .then_some(ink)
    }

    /// Sets a group's ink overflow, with `None` for ink without bounds.
    pub fn set_ink_overflow(&mut self, ink: Option<Rect>) {
        const UNBOUNDED: Rect = Rect {
            origin: Point {
                x: f32::NEG_INFINITY,
                y: f32::NEG_INFINITY,
            },
            size: Size {
                width: f32::INFINITY,
                height: f32::INFINITY,
            },
        };
        self.scrollable_overflow = ink.unwrap_or(UNBOUNDED);
    }

    /// The iframe viewport before ancestor transforms and scrolling. Consumers
    /// position child content at this origin and clip it to this content box.
    pub fn embedded_viewport(&self) -> Option<Rect> {
        if self.kind != FragmentKind::EmbeddedDocument {
            return None;
        }
        let left = self.border.left + self.padding.left;
        let top = self.border.top + self.padding.top;
        Some(Rect::new(
            self.border_box.origin.x + left,
            self.border_box.origin.y + top,
            (self.border_box.size.width - left - self.border.right - self.padding.right).max(0.0),
            (self.border_box.size.height - top - self.border.bottom - self.padding.bottom).max(0.0),
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollFrame {
    pub owner: NodeId,
    /// The document's current offset for this owner and its generation
    /// (see `crate::scroll`).
    pub offset: crate::Point,
    pub generation: u64,
    /// The sum of the document's own scrolls of this owner. The compositor adds
    /// what is new in it to an offset the document hasn't seen yet.
    pub moved: crate::Point,
    pub scrollport: Rect,
    pub content: Rect,
    /// The size of a device pixel in each axis, or 0 where the content is
    /// scrolled to its exact end. See [`Self::reachable`].
    pub pixel: [f32; 2],
    pub gutter: Edges<f32>,
    pub scroll_x: bool,
    pub scroll_y: bool,
    pub clip_x: bool,
    pub clip_y: bool,
}

impl ScrollFrame {
    /// The content as far as it can be scrolled to. As in Chromium the furthest
    /// offset is a whole number of device pixels, the difference of the sizes of
    /// the content and the scrollport when each is rounded, so that `scrollTop`
    /// reaches `scrollHeight` less `clientHeight`.
    pub fn reachable(&self) -> Rect {
        let axis = |start: f32, end: f32, from: f32, to: f32, pixel: f32| {
            let (before, after) = ((start - from).max(0.0), (to - end).max(0.0));
            if pixel <= 0.0 || before + after == 0.0 {
                return (from, to);
            }
            // Sizes are whole 64ths of a pixel, but for noise in long sums.
            let snap = |value: f32| {
                let pixels = (value * 64.0).round() / 64.0 / pixel;
                (pixels + 0.5).floor() * pixel
            };
            let all = (snap(before + (end - start) + after) - snap(end - start)).max(0.0);
            let before = if after == 0.0 {
                all
            } else {
                snap(before).min(all)
            };
            let from = if from < start { start - before } else { from };
            let to = if to > end { end + all - before } else { to };
            (from, to)
        };
        let (port, content) = (self.scrollport, self.content);
        let (left, right) = axis(
            port.origin.x,
            port.max_x(),
            content.origin.x,
            content.max_x(),
            self.pixel[0],
        );
        let (top, bottom) = axis(
            port.origin.y,
            port.max_y(),
            content.origin.y,
            content.max_y(),
            self.pixel[1],
        );
        Rect::new(left, top, right - left, bottom - top)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyConstraints {
    pub scroll_owner: NodeId,
    pub containing_rect: Rect,
    pub insets: Edges<Option<f32>>,
}

#[derive(Clone, Debug)]
pub enum FragmentContent {
    None,
    /// A group that has yet to get the fragments in it, and so no children. Its
    /// place is known, and its ink overflow is around what they will paint. A
    /// reader that gets there has to ask the engine for them.
    Late,
    EditingRect(PaintColor),
    Text(Box<[PositionedRun]>),
    Image {
        key: ImageKey,
        intrinsic_size: Size,
    },
    Canvas {
        id: NodeId,
        bitmap_size: [u32; 2],
    },
    Svg(Arc<SvgGeometry>),
    /// The cells of a table row or row group, which draws its background in
    /// each of them.
    Cells(Box<[CellArea]>),
    /// The collapsed borders of a table, over the backgrounds in it.
    Collapsed(Box<[CollapsedBorder]>),
    /// A fieldset, whose legend covers a part of the border at its top.
    Legend(LegendGap),
    /// The marker of a list item without text.
    Marker(ListMarker),
}

/// A marker with a bullet, or an image that is in its background. The rects are from its
/// border box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListMarker {
    /// Drawn in the color of the marker.
    pub bullet: Option<(BulletShape, Rect)>,
    /// Where the pointer finds it.
    pub area: Rect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BulletShape {
    Disc,
    Circle,
    Square,
    /// The triangles of a summary, by where they point.
    Down,
    Left,
    Right,
}

/// What a legend covers of the border of its fieldset, from the border box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LegendGap {
    /// How far below the top of the box the border and the backgrounds begin.
    pub inset: f32,
    /// How wide the border at the top is drawn. For what is in the box it
    /// reaches down to the end of the legend.
    pub border: f32,
    pub left: f32,
    pub width: f32,
    /// How far down it goes.
    pub height: f32,
    /// How far what is in the box without the legend reaches, from where that
    /// begins. Only this counts for the scroll size, but the legend scrolls too.
    pub content: Size,
}

/// A piece of the collapsed borders from the border box of the table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollapsedBorder {
    pub rect: Rect,
    pub vertical: bool,
    pub side: CollapsedSide,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollapsedSide {
    pub width: f32,
    pub side: BorderSide,
    /// The colour is the `currentcolor` keyword.
    pub current_color: bool,
}

/// The border box of a table cell from that of a row or row group around it.
#[derive(Clone, Debug, PartialEq)]
pub struct CellArea {
    pub rect: Rect,
    /// Clockwise from the top left. `None` for square corners.
    pub radii: Option<Box<[Position2D; 4]>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextRange {
    pub node: NodeId,
    pub start_utf16: u32,
    pub end_utf16: u32,
}

/// The DOM text behind each cluster of a run, in the order of the glyphs. Text
/// mostly goes from one unit to the next, so what is kept is where it does not.
#[derive(Clone, Default, PartialEq)]
pub struct SourceRanges(Box<[Stretch]>);

/// Ranges of the same length with the same distance from each to the next.
#[derive(Clone, Copy, PartialEq)]
struct Stretch {
    first: TextRange,
    count: u32,
    /// It wraps around in text that goes backward.
    step: u32,
}

impl Stretch {
    fn at(&self, place: u32) -> TextRange {
        let moved = place.wrapping_mul(self.step);
        TextRange {
            node: self.first.node,
            start_utf16: self.first.start_utf16.wrapping_add(moved),
            end_utf16: self.first.end_utf16.wrapping_add(moved),
        }
    }

    fn add(&mut self, range: TextRange) -> bool {
        let step = if self.count == 1 {
            range.start_utf16.wrapping_sub(self.first.start_utf16)
        } else {
            self.step
        };
        let longer = Self { step, ..*self };
        let fits = longer.at(self.count) == range;
        if fits {
            *self = longer;
            self.count += 1;
        }
        fits
    }
}

impl From<&[TextRange]> for SourceRanges {
    fn from(ranges: &[TextRange]) -> Self {
        let mut stretches: Vec<Stretch> = Vec::new();
        for &first in ranges {
            if !stretches.last_mut().is_some_and(|last| last.add(first)) {
                stretches.reserve_exact(1);
                stretches.push(Stretch {
                    first,
                    count: 1,
                    step: 0,
                });
            }
        }
        Self(stretches.into())
    }
}

impl SourceRanges {
    pub fn len(&self) -> usize {
        self.0.iter().map(|stretch| stretch.count as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = TextRange> + '_ {
        (self.0.iter()).flat_map(|stretch| (0..stretch.count).map(|place| stretch.at(place)))
    }

    /// The nodes the text is from. One can come more than once.
    pub fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.0.iter().map(|stretch| stretch.first.node)
    }
}

impl std::fmt::Debug for SourceRanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

#[derive(Clone, Debug)]
pub struct PositionedRun {
    pub font: FontInstanceId,
    /// How much larger than the layout its glyph bitmaps are made, for the
    /// transforms above it.
    pub scale: f32,
    /// CSS y in the fragment's space.
    pub baseline: f32,
    pub bidi_level: u8,
    pub glyphs: Box<[PositionedGlyph]>,
    pub source_ranges: SourceRanges,
    pub decoration_spans: Box<[DecorationSpan]>,
    /// The outline of each glyph from its position, where
    /// `-webkit-text-stroke` draws along them or the glyphs are large.
    pub outlines: Option<Box<[Arc<[PathCommand]>]>>,
    /// The outlines are filled, and there are no bitmaps of the glyphs.
    pub filled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionedGlyph {
    pub glyph_id: u32,
    /// Unsnapped, in the fragment's space. A reader snaps the position it
    /// resolves with [`crate::render::GlyphKey::snap`].
    pub position: Point,
    /// Index into the run's source_ranges.
    pub cluster: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecorationSpan {
    pub x: [f32; 2],
    pub y: f32,
    pub thickness: f32,
    pub style: DecorationStyle,
    pub color: PaintColor,
    pub kind: DecorationKind,
    /// Where the line breaks for glyphs that cross it, in order and apart.
    pub gaps: Box<[[f32; 2]]>,
}

/// The curve of a wavy line. Each wave is one cubic from `[x, center]` to
/// `[x + 2 * step, center]`, with control points in the middle, `reach` below
/// the center and `reach` above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wave {
    pub center: f32,
    pub step: f32,
    pub reach: f32,
}

impl DecorationSpan {
    /// How far the second line of a double line is from the first.
    pub fn second(&self) -> f32 {
        let distance = self.thickness + 1.0;
        match self.kind {
            DecorationKind::Underline => distance.round(),
            DecorationKind::Overline => -distance.round(),
            DecorationKind::LineThrough => distance.floor(),
        }
    }

    /// The sizes are Chromium's.
    pub fn wave(&self) -> Wave {
        let thickness = self.thickness.max(1.0);
        let offset = match self.kind {
            DecorationKind::Underline => self.thickness + 1.0,
            DecorationKind::Overline => -self.thickness - 1.0,
            DecorationKind::LineThrough => 0.0,
        };
        Wave {
            center: self.y + offset + 0.5,
            step: (2.0 * thickness + 0.5).round() + 0.5,
            reach: (3.0 * thickness + 0.5).round() + 0.5,
        }
    }

    /// The top and bottom of the line, with all its parts.
    pub fn band(&self) -> [f32; 2] {
        let bottom = self.y + self.thickness;
        match self.style {
            DecorationStyle::Double => {
                let second = self.second();
                [self.y + second.min(0.0), bottom + second.max(0.0)]
            }
            DecorationStyle::Wavy => {
                let wave = self.wave();
                // The curve turns at 0.2887 of the way to its control points.
                let half = wave.reach * 0.2887 + self.thickness.max(1.0) / 2.0;
                [wave.center - half, wave.center + half]
            }
            _ => [self.y, bottom],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecorationKind {
    Underline,
    Overline,
    LineThrough,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecorationStyle {
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// A computed color in its original color space. The components are
/// unpremultiplied; alpha is stored separately.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintColor {
    pub space: ColorSpace,
    pub components: [f32; 3],
    pub alpha: f32,
}

impl PaintColor {
    pub const TRANSPARENT: Self = Self::srgb(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Self = Self::srgb(0.0, 0.0, 0.0, 1.0);

    pub const fn srgb(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self {
            space: ColorSpace::Srgb,
            components: [red, green, blue],
            alpha,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColorSpace {
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    XyzD50,
    XyzD65,
    Hsl,
    Hwb,
    Lab,
    Lch,
    Oklab,
    Oklch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LengthPercentage {
    pub px: f32,
    /// A multiplier of the reference length, where 1.0 represents 100%.
    pub fraction: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Position2D {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PositionKind {
    #[default]
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DisplayKind {
    None,
    Contents,
    Block,
    #[default]
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    ListItem,
    Table,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Visibility {
    #[default]
    Visible,
    Hidden,
    Collapse,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Containment {
    pub size: bool,
    pub inline_size: bool,
    pub layout: bool,
    pub style: bool,
    pub paint: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StackingValues {
    pub position: PositionKind,
    pub display: DisplayKind,
    pub visibility: Visibility,
    pub z_index: Option<i32>,
    /// The relative inline boxes around a block that have a `z-index`, outer
    /// ones first. None of them has a fragment around the block.
    pub inside: Box<[(NodeId, i32)]>,
    pub isolation: bool,
    pub floating: bool,
    pub flex_or_grid_item: bool,
    /// Whether what is in the box is drawn in one go, as an inline-block is. It
    /// is set for flex and grid items that can have floats among them.
    pub atomic: bool,
    pub containment: Containment,
    pub top_layer_order: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BorderStyle {
    #[default]
    None,
    Hidden,
    Solid,
    Dotted,
    Dashed,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderSide {
    pub style: BorderStyle,
    pub color: PaintColor,
}

impl Default for BorderSide {
    fn default() -> Self {
        Self {
            style: BorderStyle::None,
            color: PaintColor::TRANSPARENT,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Outline {
    pub width: f32,
    pub offset: f32,
    /// The ring of a style of `auto`, whose corners are always round.
    pub ring: bool,
    pub side: BorderSide,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Overflow {
    #[default]
    Visible,
    Hidden,
    Clip,
    Scroll,
    Auto,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OverscrollBehavior {
    #[default]
    Auto,
    Contain,
    None,
}

/// Physical scrollbar parts in CSS paint order. Button names refer to their
/// position on the track and their scroll action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScrollbarPart {
    Base,
    Track,
    /// The track before the middle of the thumb, and after it.
    StartPiece,
    EndPiece,
    Thumb,
    StartDecrement,
    StartIncrement,
    EndDecrement,
    EndIncrement,
    Corner,
}

impl ScrollbarPart {
    pub const ALL: [Self; 10] = [
        Self::Base,
        Self::Track,
        Self::StartPiece,
        Self::EndPiece,
        Self::Thumb,
        Self::StartDecrement,
        Self::StartIncrement,
        Self::EndDecrement,
        Self::EndIncrement,
        Self::Corner,
    ];
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScrollbarPartState {
    #[default]
    Rest,
    Hover,
    Pressed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollbarPartStyle {
    pub background: PaintColor,
    pub radii: [Position2D; 4],
    pub border: [BorderSide; 4],
    pub widths: [f32; 4],
    /// Used main-axis size of a button or minimum thumb length.
    pub length: f32,
}

pub type ScrollbarPartStyles = [[Option<ScrollbarPartStyle>; 3]; 10];

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollbarAppearance {
    pub theme: crate::engine::ScrollbarTheme,
    pub overlay: bool,
    pub left: bool,
    pub thin: bool,
    /// Physical horizontal and vertical thickness. Zero suppresses that bar.
    pub thickness: [f32; 2],
    pub colors: Option<[PaintColor; 2]>,
    /// Horizontal and vertical pseudo styles, including hover and press.
    pub custom: Option<Box<[ScrollbarPartStyles; 2]>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoxPaintValues {
    pub scrollbars: Option<Arc<ScrollbarAppearance>>,
    pub resize_grip: Option<ResizeGrip>,
    /// This background has been propagated to the viewport and is drawn there.
    pub background_propagated: bool,
    pub background_clip: BackgroundClip,
    pub backgrounds: Box<[BackgroundLayer]>,
    /// Drawn in place of the border.
    pub border_image: Option<Arc<BorderImage>>,
    /// Where an inline box is cut at the ends of lines, the width of its
    /// pieces before this one and that of all. The backgrounds and the border
    /// image go over all of them as if they were on one line.
    pub strip: Option<[f32; 2]>,
    /// Elliptical corner radii in top-left, top-right, bottom-right and bottom-left order.
    pub radii: [Position2D; 4],
    pub border: Edges<BorderSide>,
    /// The border sides whose colour is the `currentcolor` keyword. Their
    /// `color` is already resolved, but inset, outset, groove and ridge
    /// sides paint Chromium's fixed grey bevel in its place.
    pub border_current_color: Edges<bool>,
    pub outline: Outline,
    pub overflow: [Overflow; 2],
    pub overscroll: [OverscrollBehavior; 2],
}

/// The bottom corner of the padding box where a resizable box shows its grip.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResizeGrip {
    Left,
    Right,
}

impl ResizeGrip {
    /// The part of the padding box that takes hold of the grip.
    pub fn area(self, padding_box: Rect) -> Rect {
        let side = 15.0;
        let x = match self {
            Self::Left => padding_box.origin.x,
            Self::Right => padding_box.max_x() - side,
        };
        Rect::new(x, padding_box.max_y() - side, side, side)
            .intersection(&padding_box)
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BackgroundClip {
    #[default]
    Border,
    Padding,
    Content,
    Text,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GeometryBox {
    Margin,
    Border,
    Padding,
    Content,
    Fill,
    Stroke,
    View,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Repeat {
    Repeat,
    Space,
    Round,
    NoRepeat,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageSize {
    Explicit([Option<LengthPercentage>; 2]),
    Contain,
    Cover,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundLayer {
    pub image: BackgroundImage,
    pub origin: GeometryBox,
    pub clip: BackgroundClip,
    pub size: ImageSize,
    pub position: Position2D,
    pub repeat: [Repeat; 2],
    pub attachment: Attachment,
    /// With the layers below it.
    pub blend: BlendMode,
}

/// What a mask draws over the layers below it.
#[derive(Clone, Debug, PartialEq)]
pub struct MaskLayer {
    /// The box it is in. `None` for one that no box clips.
    pub clip: Option<BackgroundClip>,
    /// Whether those below stay as they are outside of that box.
    pub bounded: bool,
    pub compose: MaskCompose,
    /// Solid without one.
    pub image: Option<BackgroundLayer>,
}

/// How a layer of a mask goes over what is below it. Only how much each covers
/// counts, and not its colors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaskCompose {
    Over,
    /// What both cover.
    In,
    /// What the layer covers and those below do not.
    Out,
    /// What the layer leaves of those below.
    Cut,
    /// What only one of them covers.
    Xor,
    /// The sum of both.
    Plus,
}

/// What a background image moves with.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Attachment {
    #[default]
    Scroll,
    Fixed,
    Local,
}

/// The computed values of the `border-image` properties, by side from the top
/// on, clockwise.
#[derive(Clone, Debug, PartialEq)]
pub struct BorderImage {
    pub image: BackgroundImage,
    /// The size of the image, or `None` for one that takes that of the area.
    pub natural_size: Option<Size>,
    pub slice: [ImageSlice; 4],
    /// Whether the middle of the image is drawn too.
    pub fill: bool,
    pub width: [ImageSideWidth; 4],
    pub outset: [ImageOutset; 4],
    pub repeat: [ImageTiling; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageSlice {
    /// In pixels of the image.
    Number(f32),
    /// Of the size of the image.
    Fraction(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageSideWidth {
    /// That of the slice.
    Auto,
    /// A multiple of the width of the border.
    Number(f32),
    /// Of the border image area.
    Length(LengthPercentage),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageOutset {
    /// A multiple of the width of the border.
    Number(f32),
    Length(f32),
}

/// How the sides and the middle of a border image fill their place.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageTiling {
    Stretch,
    Repeat,
    Round,
    Space,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BackgroundImage {
    Image(ImageKey),
    Gradient(Arc<Gradient>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HueInterpolation {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub geometry: GradientGeometry,
    pub space: ColorSpace,
    pub hue: HueInterpolation,
    pub stops: Box<[GradientStop]>,
    pub repeating: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientGeometry {
    Linear {
        angle_radians: f32,
    },
    /// Between two points, as SVG has it.
    Between {
        start: Point,
        end: Point,
    },
    LinearTo {
        horizontal: i8,
        vertical: i8,
    },
    Radial {
        center: Position2D,
        extent: RadialExtent,
        circle: bool,
    },
    Conic {
        center: Position2D,
        from_radians: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RadialExtent {
    Explicit(Position2D),
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StopPosition {
    Length(LengthPercentage),
    AngleRadians(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientStop {
    Color {
        position: Option<StopPosition>,
        color: PaintColor,
    },
    Hint(StopPosition),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub offset: Point,
    pub blur: f32,
    pub spread: f32,
    pub color: PaintColor,
    pub inset: bool,
}

/// Computed CSS `image-rendering` for replaced images.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ImageRendering {
    #[default]
    Auto,
    Smooth,
    HighQuality,
    Pixelated,
    CrispEdges,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ObjectFit {
    #[default]
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

/// The line that `-webkit-text-stroke` draws along the outlines of glyphs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStroke {
    pub width: f32,
    pub color: PaintColor,
    /// `paint-order` puts the fill of the glyphs over it.
    pub under_fill: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArtValues {
    /// Of text, that of `-webkit-text-fill-color`.
    pub color: PaintColor,
    pub text_stroke: Option<TextStroke>,
    /// Alternative ink or rectangle fill for an unfocused system highlight.
    pub inactive_selection_color: Option<PaintColor>,
    pub accent_color: Option<PaintColor>,
    pub background_color: PaintColor,
    pub box_shadows: Box<[Shadow]>,
    pub text_shadows: Box<[Shadow]>,
    pub object_fit: ObjectFit,
    pub object_position: Position2D,
}

impl Default for ArtValues {
    fn default() -> Self {
        Self {
            color: PaintColor::BLACK,
            text_stroke: None,
            inactive_selection_color: None,
            accent_color: None,
            background_color: PaintColor::TRANSPARENT,
            box_shadows: Box::default(),
            text_shadows: Box::default(),
            object_fit: ObjectFit::Fill,
            object_position: Position2D {
                x: LengthPercentage {
                    px: 0.0,
                    fraction: 0.5,
                },
                y: LengthPercentage {
                    px: 0.0,
                    fraction: 0.5,
                },
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCommand {
    Move(Point),
    Line(Point),
    Quad {
        control: Point,
        to: Point,
    },
    Cubic {
        control1: Point,
        control2: Point,
        to: Point,
    },
    Close,
}

impl PathCommand {
    /// The command with each of its points moved.
    pub fn map(self, point: impl Fn(Point) -> Point) -> Self {
        match self {
            Self::Move(to) => Self::Move(point(to)),
            Self::Line(to) => Self::Line(point(to)),
            Self::Quad { control, to } => Self::Quad {
                control: point(control),
                to: point(to),
            },
            Self::Cubic {
                control1,
                control2,
                to,
            } => Self::Cubic {
                control1: point(control1),
                control2: point(control2),
                to: point(to),
            },
            Self::Close => Self::Close,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClipShape {
    Inset {
        edges: Edges<LengthPercentage>,
        radii: [Position2D; 4],
    },
    Ellipse {
        center: Position2D,
        radii: Position2D,
    },
    Polygon {
        points: Box<[Position2D]>,
        fill_rule: FillRule,
    },
    Path {
        commands: Arc<[PathCommand]>,
        fill_rule: FillRule,
    },
    Box,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub reference_box: GeometryBox,
    pub shape: ClipShape,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SvgPaint {
    Color(PaintColor),
    /// Its lengths are in the space of the commands of the path.
    Gradient(Arc<Gradient>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SvgStroke {
    pub paint: SvgPaint,
    pub width: f32,
    pub dash_array: Box<[f32]>,
    pub dash_offset: f32,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub miter_limit: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineJoin {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SvgPath {
    pub commands: Arc<[PathCommand]>,
    pub fill: Option<SvgPaint>,
    pub fill_rule: FillRule,
    pub stroke: Option<SvgStroke>,
    /// What is outside of any of them does not show.
    pub clips: Box<[Clip]>,
    pub transform: [[f32; 4]; 4],
}

/// A part of an SVG that is more than paths, such as one with a mask or a filter,
/// as an image of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgPicture {
    pub key: ImageKey,
    /// In the space of the SVG. It is as large as the image.
    pub rect: Rect,
    pub clips: Box<[Clip]>,
    /// How it goes with what is below the SVG as well.
    pub blend: BlendMode,
    /// How many of the paths are below it.
    pub above: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SvgGeometry {
    pub paths: Box<[SvgPath]>,
    /// The lowest first.
    pub pictures: Box<[SvgPicture]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transform {
    /// Column-major matrix.
    Matrix([[f32; 4]; 4]),
    Translate {
        xy: Position2D,
        z: f32,
    },
    /// `rotate()`, `rotateX()`, `rotateY()`, `rotateZ()` and `rotate3d()`:
    /// `angle` radians about the unit vector `axis`, clockwise on screen for
    /// a positive angle about z. Animation keyframes keep the angle, because
    /// as a matrix `rotate(360deg)` is the same as no rotation at all.
    Rotate {
        axis: [f32; 3],
        angle: f32,
    },
    /// `scale()`, `scaleX()`, `scaleY()`, `scaleZ()` and `scale3d()`.
    Scale {
        x: f32,
        y: f32,
        z: f32,
    },
    /// `skew()`, `skewX()` and `skewY()`, in radians.
    Skew {
        x: f32,
        y: f32,
    },
}

impl Transform {
    /// The column-major matrix of this function in a reference box of `size`,
    /// using the CSS Transforms formulas.
    pub fn matrix(&self, size: crate::Size) -> [[f32; 4]; 4] {
        let mut m = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        match *self {
            Self::Matrix(matrix) => return matrix,
            Self::Translate { xy, z } => {
                m[3] = [
                    xy.x.px + xy.x.fraction * size.width,
                    xy.y.px + xy.y.fraction * size.height,
                    z,
                    1.0,
                ];
            }
            Self::Rotate {
                axis: [x, y, z],
                angle,
            } => {
                let (s, c) = angle.sin_cos();
                let t = 1.0 - c;
                m[0] = [t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0.0];
                m[1] = [t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0.0];
                m[2] = [t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0.0];
            }
            Self::Scale { x, y, z } => {
                m[0][0] = x;
                m[1][1] = y;
                m[2][2] = z;
            }
            Self::Skew { x, y } => {
                m[0][1] = y.tan();
                m[1][0] = x.tan();
            }
        }
        m
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    DropShadow(Shadow),
    /// A drop shadow in the place of what it is of.
    ShadowOnly(Shadow),
    Grayscale(f32),
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AnimatedValue {
    Opacity(f32),
    Transform(Box<[Transform]>),
    Filter(Box<[Filter]>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Easing {
    Linear,
    CubicBezier([f32; 4]),
    Steps {
        count: u32,
        jump_start: bool,
        jump_end: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimationKeyframe {
    pub offset: f32,
    pub value: AnimatedValue,
    pub easing: Easing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompositorAnimation {
    pub id: u64,
    pub start: std::time::Instant,
    pub delay_seconds: f64,
    pub duration: std::time::Duration,
    pub iterations: f64,
    pub direction: AnimationDirection,
    pub fill: AnimationFill,
    pub keyframes: Box<[AnimationKeyframe]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnimationDirection {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnimationFill {
    None,
    Forwards,
    Backwards,
    Both,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PropertyValues {
    pub transform: Box<[Transform]>,
    pub transform_origin: Position2D,
    pub transform_origin_z: f32,
    pub transform_box: GeometryBox,
    pub perspective: Option<f32>,
    pub perspective_origin: Position2D,
    /// `transform-style: preserve-3d`, which [`Self::keeps_depth`] may not use.
    pub preserve_3d: bool,
    /// A property other than an animation makes the used `transform-style`
    /// flat.
    pub grouped: bool,
    /// The box is right in an inline one, which is always flat.
    pub in_inline: bool,
    /// `backface-visibility: hidden`: nothing shows from behind.
    pub backface_hidden: bool,
    pub will_change_transform: bool,
    /// `will-change` names a property that can make a stacking context.
    pub will_change_context: bool,
    /// `will-change` names an effect, which makes a stacking context on inline
    /// boxes too.
    pub will_change_effect: bool,
    pub clip: Option<Clip>,
    /// What the `clip` property leaves of a positioned box, from the origin
    /// of its border box. It makes no stacking context.
    pub clip_rect: Option<Rect>,
    /// The layers of the mask, the lowest one first.
    pub mask: Option<Arc<[MaskLayer]>>,
    pub opacity: f32,
    pub filters: Box<[Filter]>,
    pub backdrop_filters: Box<[Filter]>,
    pub blend: BlendMode,
    pub animations: Box<[CompositorAnimation]>,
}

impl PropertyValues {
    /// Whether the used `transform-style` is `preserve-3d`: the boxes right in
    /// this one keep their depth in the space around it.
    pub fn keeps_depth(&self) -> bool {
        let effect = |animation: &CompositorAnimation| {
            animation
                .keyframes
                .iter()
                .any(|frame| !matches!(frame.value, AnimatedValue::Transform(_)))
        };
        self.preserve_3d && !self.grouped && !self.animations.iter().any(effect)
    }

    /// Whether the boxes right in this one have a depth at all, which its
    /// perspective also sees.
    pub fn has_depth_inside(&self) -> bool {
        self.keeps_depth() || self.perspective.is_some()
    }
}

impl Default for PropertyValues {
    fn default() -> Self {
        let center = LengthPercentage {
            px: 0.0,
            fraction: 0.5,
        };
        let origin = Position2D {
            x: center,
            y: center,
        };
        Self {
            transform: Box::default(),
            transform_origin: origin,
            transform_origin_z: 0.0,
            transform_box: GeometryBox::Border,
            perspective: None,
            perspective_origin: origin,
            preserve_3d: false,
            grouped: false,
            in_inline: false,
            backface_hidden: false,
            will_change_transform: false,
            will_change_context: false,
            will_change_effect: false,
            clip: None,
            clip_rect: None,
            mask: None,
            opacity: 1.0,
            filters: Box::default(),
            backdrop_filters: Box::default(),
            blend: BlendMode::Normal,
            animations: Box::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PointerEvents {
    #[default]
    Auto,
    None,
    VisiblePainted,
    VisibleFill,
    VisibleStroke,
    Visible,
    Painted,
    Fill,
    Stroke,
    All,
    BoundingBox,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Cursor {
    #[default]
    Auto,
    Default,
    None,
    ContextMenu,
    Help,
    Pointer,
    Progress,
    Wait,
    Cell,
    Crosshair,
    Text,
    VerticalText,
    Alias,
    Copy,
    Move,
    NoDrop,
    NotAllowed,
    Grab,
    Grabbing,
    EResize,
    NResize,
    NeResize,
    NwResize,
    SResize,
    SeResize,
    SwResize,
    WResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ColResize,
    RowResize,
    AllScroll,
    ZoomIn,
    ZoomOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InteractionValues {
    pub pointer_events: PointerEvents,
    pub cursor: Cursor,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaintValues {
    pub image_rendering: ImageRendering,
    pub stacking: StackingValues,
    pub box_paint: BoxPaintValues,
    pub art: ArtValues,
    pub properties: PropertyValues,
    pub interaction: InteractionValues,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_follows_changes_unless_it_falls_far_behind() {
        let id = FragmentId;
        let mut fragments = Fragments::default();
        let seen = fragments.seen();
        assert_eq!(fragments.changes_since(seen), Some(&[][..]));
        fragments.remove(&id(1));
        assert_eq!(fragments.changes_since(seen), Some(&[id(1)][..]));
        let later = fragments.seen();
        assert_eq!(fragments.changes_since(later), Some(&[][..]));
        assert_eq!(fragments.clone().changes_since(later), None);
        assert_eq!(Fragments::default().changes_since(seen), None);
        // A log longer than the document costs more than comparing all of it.
        for _ in 0..200 {
            fragments.remove(&id(2));
        }
        let recent = fragments.seen();
        for _ in 0..60 {
            fragments.remove(&id(3));
        }
        assert_eq!(fragments.changes_since(later), None);
        assert_eq!(fragments.changes_since(recent), Some(&[id(3); 60][..]));
    }

    #[test]
    fn groups_place_what_is_below_them_from_the_root_down() {
        let fragment = |id: u64, kind, parent: Option<u64>, children: &[u64], at: (f32, f32)| {
            let mut fragment = Fragment {
                id: FragmentId(id),
                owner: NodeId::from_raw(1),
                kind,
                parent: parent.map(FragmentId),
                containing_block: parent.map(FragmentId),
                children: children.iter().copied().map(FragmentId).collect(),
                border_box: Rect::new(at.0, at.1, 10.0, 10.0),
                padding: Edges::default(),
                border: Edges::default(),
                margin: Edges::default(),
                first_baseline: None,
                last_baseline: None,
                scrollable_overflow: Rect::default(),
                scroll: None,
                sticky: None,
                content: FragmentContent::None,
                style: Arc::default(),
            };
            fragment.scrollable_overflow = fragment.border_box;
            (FragmentId(id), fragment)
        };
        // Values whose sum depends on the order it is taken in.
        let (outer, inner, item) = (1.0e8_f32, 3.0_f32, 2.0_f32);
        let tree = FragmentTree {
            root: FragmentId(1),
            ime_area: None,
            caret: None,
            nodes: Fragments::from([
                fragment(1, FragmentKind::Viewport, None, &[2], (0.0, 0.0)),
                fragment(2, FragmentKind::Box, Some(1), &[3], (5.0, 7.0)),
                fragment(3, FragmentKind::Group, Some(2), &[4], (5.0, outer)),
                fragment(4, FragmentKind::Group, Some(3), &[5], (0.0, inner)),
                fragment(5, FragmentKind::Box, Some(4), &[6], (0.0, item)),
                fragment(6, FragmentKind::Text, Some(5), &[], (1.0, inner)),
            ]),
            generation: 0,
            scroll_revision: 0,
        };
        let ids: Vec<_> = tree.nodes.values().map(|fragment| fragment.id).collect();
        assert!(ids.is_sorted() && ids.len() == tree.nodes.len(), "{ids:?}");
        assert_eq!(tree.origin(FragmentId(2)), Point::default());
        assert_eq!(tree.origin(FragmentId(3)), Point::default());
        assert_eq!(tree.origin(FragmentId(4)), Point { x: 5.0, y: outer });
        let inside = Point {
            x: 5.0,
            y: outer + inner,
        };
        assert_eq!(tree.origin(FragmentId(5)), inside);
        assert_eq!(tree.origin(FragmentId(6)), inside);
        assert_ne!((outer + inner) + item, outer + (inner + item));
        assert_eq!(
            tree.resolve(FragmentId(5), tree.nodes[&FragmentId(5)].border_box),
            Rect::new(5.0, (outer + inner) + item, 10.0, 10.0)
        );
        let item = &tree.nodes[&FragmentId(5)];
        let moved = item.moved(tree.origin(item.id));
        assert_eq!(moved.border_box, tree.resolve(item.id, item.border_box));
        assert_eq!(moved.scrollable_overflow, moved.border_box);
        // A group's ink is in its own space, which stays as the group moves.
        let mut group = tree.nodes[&FragmentId(4)].clone();
        let ink = Rect::new(-2.0, 1.0, 20.0, 30.0);
        group.set_ink_overflow(Some(ink));
        assert_eq!(group.moved(tree.origin(group.id)).ink_overflow(), Some(ink));
        group.set_ink_overflow(None);
        assert_eq!(group.moved(tree.origin(group.id)).ink_overflow(), None);
        assert_eq!(item.ink_overflow(), None);
        let walked = [3, 4].into_iter().fold(Point::default(), |outer, id| {
            FragmentTree::inside(outer, &tree.nodes[&FragmentId(id)])
        });
        assert_eq!(walked, inside);
        // Outside groups a rectangle is already in the document's space.
        let rect = Rect::new(-0.0, 1.0, 2.0, 3.0);
        assert_eq!(
            tree.resolve(FragmentId(2), rect).origin.x.to_bits(),
            (-0.0_f32).to_bits()
        );
    }

    #[test]
    fn a_page_that_goes_takes_its_room_along() {
        let mut nodes = Fragments::default();
        let fragment = |id| Fragment {
            id: FragmentId(id),
            owner: NodeId::NONE,
            kind: FragmentKind::Line,
            parent: None,
            containing_block: None,
            children: Box::default(),
            border_box: Rect::default(),
            padding: Edges::default(),
            border: Edges::default(),
            margin: Edges::default(),
            first_baseline: None,
            last_baseline: None,
            scrollable_overflow: Rect::default(),
            scroll: None,
            sticky: None,
            content: FragmentContent::None,
            style: Arc::default(),
        };
        for id in 0..50_000 {
            nodes.insert(FragmentId(id), fragment(id));
        }
        for id in 20..50_000 {
            nodes.remove(&FragmentId(id));
        }
        assert!(nodes.values().map(|node| node.id.0).eq(0..20));
        assert_eq!(nodes.nodes.pages(), 1);
        assert!(nodes.changed.capacity() <= 2 * KEPT_ROOM);
    }

    #[test]
    fn source_ranges_give_every_cluster_its_own() {
        let mut state = 7u32;
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        for _ in 0..2000 {
            let mut ranges: Vec<TextRange> = Vec::new();
            let (mut node, mut start, mut length, mut backward) = (1, 0u32, 1, false);
            for _ in 0..random(40) {
                match random(14) {
                    0 => (node, start) = (random(3) + 1, random(50)),
                    1 => length = random(3),
                    2 => start += random(5),
                    3 => backward = !backward,
                    _ => {}
                }
                if backward {
                    start = start.saturating_sub(length);
                }
                ranges.push(TextRange {
                    node: NodeId::from_raw(node),
                    start_utf16: start,
                    end_utf16: start + length,
                });
                if !backward {
                    start += length;
                }
            }
            let kept = SourceRanges::from(&*ranges);
            assert_eq!(kept.iter().collect::<Vec<_>>(), ranges);
            assert_eq!(kept.len(), ranges.len());
            assert_eq!(kept.is_empty(), ranges.is_empty());
            let mut nodes: Vec<_> = kept.nodes().collect();
            nodes.dedup();
            let mut expected: Vec<_> = ranges.iter().map(|range| range.node).collect();
            expected.dedup();
            assert_eq!(nodes, expected);
        }
        let word: Vec<_> = (0..500)
            .map(|unit| TextRange {
                node: NodeId::from_raw(1),
                start_utf16: unit,
                end_utf16: unit + 1,
            })
            .collect();
        assert_eq!(SourceRanges::from(&*word).0.len(), 1);
    }

    /// Every fragment of a page is one of these, and the paint input holds
    /// another of nearly the same size. Growing the struct costs the whole
    /// page, so a change that does must raise this bound on purpose.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_fragment_stays_within_its_size_budget() {
        assert_eq!(std::mem::size_of::<Edges<f32>>(), 16);
        let size = std::mem::size_of::<Fragment>();
        assert!(size <= 256, "Fragment is {size} bytes; the budget is 256");
    }
}
