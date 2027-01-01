// SPDX-License-Identifier: MIT
//! The box tree, which layout keeps between updates.
use std::{
    cmp::Reverse,
    collections::BTreeMap,
    ops::{Index, IndexMut},
    rc::Rc,
};

use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use style::{
    properties::ComputedValues,
    values::specified::box_::{DisplayInside, DisplayOutside, ScrollbarGutter},
};
use taffy::{Baselines, ContainingBlockClaims, DetailedLayoutInfo, Layout};
use vellium_assets::{Image, IntrinsicSize};
use vellium_text::Fonts;
use vellium_types::{
    NodeId, Point, Rect,
    fragment::{Edges, FragmentId, FragmentKind, ScrollbarAppearance},
};

use crate::{
    Css, Id, LayoutCounts,
    anchored::{Anchored, Anchors},
    boxes::Alike,
    clamp::{Clamp, lines_shown},
    controls, css,
    css::Calcs,
    css::stylo::Overflow,
    foresight::Foresight,
    fragments::glyphs::Lists,
    inline::{Inline, LineCache},
    limits::Limits,
    reach::{Reach, Transformed, scrolls},
    relative::Mover,
    results::{Question, Questions, Results, Subgrid},
    shaping, splice,
    stacks::{self, Escapes, Held, Stack},
    table,
};

pub(crate) struct BoxTree<'a> {
    pub boxes: Boxes,
    pub calcs: Rc<Calcs>,
    pub fonts: &'a mut Fonts,
    pub lines: &'a mut LineCache,
    /// Whether the innermost running computation places its children, and
    /// does not only measure them.
    pub placing: bool,
    /// Whether a box around measures itself with full layouts now, and remembers what
    /// comes of them for longer than the boxes in it.
    pub measuring: bool,
    /// Which layout of a box is under way, by `Boxes::passes`, or none.
    pub pass: u32,
    /// Boxes that a size-only computation laid out in full, such as for a
    /// baseline. Their layout may not be the one their parent placed.
    pub speculative: Vec<Id>,
    /// The boxes with `-webkit-line-clamp` that were laid out, and whether each
    /// has more than it shows. The last time is the one that counts.
    pub clamped: Vec<(Id, bool)>,
    /// Boxes that a table gave their borders, which have no room for scrollbars
    /// in them yet.
    pub bordered: Vec<Id>,
    pub transformed: Transformed,
    pub anchors: Anchors,
    /// The lines used in the box being laid out, if it is in one with
    /// `-webkit-line-clamp`.
    pub clamp: Option<Clamp>,
    pub counts: LayoutCounts,
    /// `None` to shape all text on this thread.
    pub ahead: Option<shaping::Ahead>,
    pub foresight: Option<Foresight>,
    /// `None` to list all glyphs on this thread.
    pub lists: Option<Lists>,
    /// Whether the fragments in segments can wait until something needs them.
    pub leaves_late: bool,
    pub alike: Alike,
    /// See [`crate::StaticDocument::with_nesting_shortcuts`].
    pub without_shortcuts: bool,
    pub questions: Questions,
    styles: Styles,
    projected: Projected,
}

/// What layout takes from each computed style, by its address, which the entry keeps
/// alive.
type Projected = FxHashMap<*const ComputedValues, (Css, Rc<taffy::Style<style::Atom>>)>;

/// The last box style made from each computed style and for each kind of box,
/// by the address of the computed style, which the entry keeps alive. The style
/// of a paragraph or of a box without a computed style is by its kind alone.
type Styles =
    FxHashMap<(Option<*const ComputedValues>, u8), (Option<Css>, Rc<taffy::Style<style::Atom>>)>;

/// Boxes by id. The slots of removed boxes are used again.
#[derive(Debug, Default)]
pub(crate) struct Boxes {
    slots: Vec<Option<Box<BoxNode>>>,
    free: Vec<usize>,
    /// Counts updates, so that a box can tell whether this one built it.
    pub epoch: u32,
    /// The group fragments of segments removed since the last emission.
    pub dropped: Vec<FragmentId>,
    /// What was in the row groups that a table being built again kept. The rows
    /// that did not go back into one are removed after that.
    pub left_out: Vec<Id>,
    /// How many layouts of boxes there were.
    pub passes: u32,
    /// Whether a box has had `limits`.
    pub has_limits: bool,
    /// Whether a stack has had segments.
    pub has_segments: bool,
}

/// Mostly one or two.
pub(crate) type Ids = SmallVec<[Id; 2]>;

#[derive(Debug)]
pub(crate) struct BoxNode {
    pub owner: NodeId,
    pub kind: FragmentKind,
    pub css: Option<Css>,
    /// Boxes with the same style share it, and one that changes its own gets a
    /// copy.
    pub style: Rc<taffy::Style<style::Atom>>,
    pub content: Content,
    pub children: Vec<Id>,
    pub hoisted: Vec<Id>,
    pub parent: Option<Id>,
    /// The segment box that lays this one out, when that is not its parent.
    pub segment: Option<Id>,
    /// What few boxes have. Read it through the box itself.
    pub rare: Option<Box<RareParts>>,
    pub escapes: Escapes,
    /// The box that placed this one, when that is not its parent.
    pub containing: Option<Id>,
    /// Whether one of the children has any.
    pub moves_children: bool,
    /// Whether floats among the children come before a line that has them after
    /// some of it in the document.
    pub floats_pass_line: bool,
    pub layout: Layout,
    /// How far the margin boxes in a scroll container reach, with its padding.
    pub flow: taffy::Rect<f32>,
    pub cache: Results,
    /// What the parent asked when it last placed this box.
    pub asked: Option<Rc<Question>>,
    pub baselines: Baselines,
    /// Laid out at a height that comes from what is in it, or from its limits.
    pub open_height: bool,
    /// Being measured as if it had no `aspect-ratio`.
    pub without_ratio: bool,
    pub is_fieldset: bool,
    pub claims: ContainingBlockClaims,
    /// A fixed box in the top layer, which only the viewport can contain.
    pub in_top_layer: bool,
    /// How far a table cell's layout moved its in-flow children down for
    /// `vertical-align` since they were last laid out.
    pub content_offset: f32,
    /// An anonymous table box, which belongs to no element of its own.
    pub anonymous: bool,
    /// The element around it makes an inline box, noted only for a box that
    /// can have a transform.
    pub in_inline: bool,
    /// Built again with a style that the box around it lays it out by.
    pub restyled: bool,
    /// Whether its first child is the marker of a list item, outside of the lines.
    pub has_marker: bool,
    pub footing: Footing,
    /// The update that built this box or last kept it in a rebuilt parent.
    pub epoch: u32,
    /// The update that built it.
    pub built: u32,
    /// Built, but not yet linked to its parent, or no longer.
    pub fresh: bool,
    pub emission: Emission,
}

/// What of a box stands on the baseline of a line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Footing {
    /// The last line in it, or else the bottom of its margin.
    #[default]
    Text,
    /// The same with a button, but without text the bottom of its content.
    Button,
    /// The bottom of the box itself, as for a slider.
    Border,
    /// The bottom of its margin, whatever is in it, as for a bar.
    Margin,
    /// A group in a list box, whose rows count there.
    Group,
}

/// The parts of a [`BoxNode`] that few boxes have. To write one of them, even if
/// it is empty, makes room for all.
#[derive(Debug)]
pub(crate) struct RareParts {
    /// The segments of a long stack, which Taffy lays out in place of its
    /// children.
    pub stack: Option<Box<Stack>>,
    pub held: Option<Box<Held>>,
    /// The fragment of the relative inline box that `containing`, a
    /// paragraph, placed this one against.
    pub containing_inline: Option<FragmentId>,
    /// The relative inline boxes around a block-level box, outer ones first.
    /// They move it after layout.
    pub movers: Vec<Mover>,
    /// What the box scrolls with the transforms in it, where that is not the
    /// overflow in `layout`.
    pub reach: Option<Box<Reach>>,
    /// The area the box adds to the one around it, where transforms change it.
    pub shown: Option<taffy::Rect<f32>>,
    pub scrollbars: Option<std::sync::Arc<ScrollbarAppearance>>,
    pub used_overflow: Option<[Overflow; 2]>,
    pub gutter: Edges<f32>,
    /// The style to measure its content with, if it is too small for its scrollbars.
    pub measured_style: Option<Rc<taffy::Style<style::Atom>>>,
    pub details: DetailedLayoutInfo<style::Atom>,
    /// The sizes a table took over from its cell.
    pub cell: Option<table::CellSizes>,
    /// Whether a cell is in a row or column that is hidden by `visibility: collapse`.
    pub in_hidden_track: bool,
    /// How many lines it shows, with `-webkit-line-clamp`.
    pub clamps: Option<u32>,
    /// Whether something came after the last of those lines before, so that the
    /// next layout asks for the same and finds the answers that are kept.
    pub clamp_followed: bool,
    /// The child with the last line shown, if there is more after that line or
    /// it is in a box where there is.
    pub last_shown: Option<Id>,
    /// What the marker of a list item shows.
    pub label: Option<crate::markers::Label>,
    /// The sizes it takes from its content or its container as limits.
    pub limits: Option<Limits>,
    /// The height that percentages in it go by while it is laid out, where its
    /// content gives it another.
    pub percentage_height: Option<f32>,
    /// Being measured for the height of its content.
    pub measures_content: bool,
    /// The tracks it has from the grid around it, if it is a subgrid.
    pub subgrid: Option<Rc<Subgrid>>,
    /// What an out-of-flow box goes by that others give a place.
    pub anchored: Option<Box<Anchored>>,
    /// What a fieldset knows of the legend on its border, its first child.
    pub legend: Option<Box<crate::fieldset::Legend>>,
    /// How many of its rows a list box is high.
    pub rows: Option<crate::controls::Rows>,
}

impl RareParts {
    pub const EMPTY: Self = Self {
        stack: None,
        held: None,
        containing_inline: None,
        movers: Vec::new(),
        reach: None,
        shown: None,
        scrollbars: None,
        used_overflow: None,
        gutter: Edges {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        },
        measured_style: None,
        details: DetailedLayoutInfo::None,
        cell: None,
        in_hidden_track: false,
        clamps: None,
        clamp_followed: false,
        last_shown: None,
        label: None,
        limits: None,
        percentage_height: None,
        measures_content: false,
        subgrid: None,
        anchored: None,
        legend: None,
        rows: None,
    };
    const NONE: &Self = &Self::EMPTY;
}

impl std::ops::Deref for BoxNode {
    type Target = RareParts;
    fn deref(&self) -> &RareParts {
        self.rare.as_deref().unwrap_or(RareParts::NONE)
    }
}

impl std::ops::DerefMut for BoxNode {
    fn deref_mut(&mut self) -> &mut RareParts {
        self.rare.get_or_insert_with(|| Box::new(RareParts::EMPTY))
    }
}

/// What the fragments of a box were last made from.
#[derive(Debug, Default)]
pub(crate) struct Emission {
    /// The box's own fragment. Lines have none.
    pub fragment: Option<FragmentId>,
    pub context: Option<Context>,
    /// The box's origin in the unscrolled document, in the space of the
    /// segment around it, if any.
    pub origin: Point,
    /// The fragments have to be made again.
    pub stale: bool,
    /// Something other than the layout changed that went into them.
    pub outdated: bool,
    /// Only what the box scrolls changed.
    pub reached: bool,
    /// Only the colors and cursors in it changed.
    pub recolored: bool,
    /// This box or one below it needs a visit.
    pub touched: bool,
    /// The children that do.
    pub below: Ids,
    /// The pass that visited the box last.
    pub pass: u32,
    /// Nothing in this segment has fragments yet.
    pub late: bool,
}

/// What a box's fragment takes from its ancestors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Context {
    pub parent: Option<FragmentId>,
    pub containing: Option<FragmentId>,
    pub scroll_owner: NodeId,
    /// The parent's content box, which limits a sticky box.
    pub content: Rect,
    pub flex_or_grid_item: bool,
    /// Such an item in a box with floats.
    pub atomic: bool,
}

#[derive(Debug)]
pub(crate) enum Content {
    Container,
    Segment(Box<stacks::Segment>),
    Table(Box<table::Table>),
    /// Captions, with a box between them for the table that they belong to.
    Captioned,
    /// A row or row group. The table lays it out with the cells in it.
    Part(Box<table::PartContent>),
    /// The background of a table column or column group. These come before all
    /// else in the table.
    Column(Box<table::PartContent>),
    InlineEdge(bool),
    /// The place on the line of an inline box with nothing in it, or where one
    /// starts that has no text of its own.
    InlineMark(Box<crate::inline::Mark>),
    Inline(Box<Inline>),
    Replaced(Box<(IntrinsicSize, Replacement)>),
    Control(Box<controls::Control>),
}

#[derive(Debug)]
pub(crate) enum Replacement {
    IFrame,
    Image(Image),
    Canvas([u32; 2]),
    BrokenImage,
    EmptyImage,
    Svg,
    /// The marker of a list item, and how far down its baseline is.
    Marker(vellium_types::fragment::ListMarker, f32),
}

impl Boxes {
    pub fn get(&self, id: Id) -> Option<&BoxNode> {
        self.slots.get(usize::from(id))?.as_deref()
    }

    pub fn len(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    fn insert(&mut self, node: BoxNode) -> Id {
        let node = Some(Box::new(node));
        if let Some(index) = self.free.pop() {
            self.slots[index] = node;
            return Id::from(index);
        }
        self.slots.push(node);
        Id::from(self.slots.len() - 1)
    }

    pub fn remove(&mut self, id: Id) -> Box<BoxNode> {
        let index = usize::from(id);
        self.free.push(index);
        self.slots[index].take().expect("a live box")
    }

    /// Puts the box `new` in the place of `old`, whose id other boxes hold,
    /// and gives the old one the new one's id.
    pub fn replace(&mut self, old: Id, new: Id) {
        self.slots.swap(usize::from(old), usize::from(new));
    }

    /// The box that lays `id` out: its segment or else its parent.
    pub fn layout_parent(&self, id: Id) -> Option<Id> {
        let node = &self[id];
        node.segment.or(node.parent)
    }

    /// The box or segment before or after `id` in its parent or on its level
    /// of a stack. That can also be an item that stands apart from the segments.
    pub fn beside(&self, id: Id, forward: bool) -> Option<Id> {
        let node = &self[id];
        let is_segment = |id: Id| matches!(self[id].content, Content::Segment(_));
        if node.segment.is_none()
            && !is_segment(id)
            && let Some(stack) = node.parent.and_then(|parent| self[parent].stack.as_ref())
        {
            let at = splice::position(&stack.top, id);
            let nearest = |&other: &Id| self.nearest_item(other, forward);
            return match forward {
                true => stack.top[at + 1..].iter().find_map(nearest),
                false => stack.top[..at].iter().rev().find_map(nearest),
            };
        }
        let list = match (node.segment, node.parent) {
            (Some(segment), _) => &self[segment].children,
            (None, Some(parent)) => match &self[parent].stack {
                Some(stack) => &stack.top,
                None => &self[parent].children,
            },
            (None, None) => return None,
        };
        let at = splice::position(list, id);
        let next = if forward {
            list.get(at + 1)
        } else {
            list[..at].last()
        };
        // A splice can leave a segment empty until the stack is cut again.
        next.copied().or_else(|| {
            let mut around = node.segment?;
            loop {
                around = self.beside(around, forward)?;
                if !is_segment(around) {
                    return Some(around);
                }
                let items = &self[around].children;
                let nearest = if forward { items.first() } else { items.last() };
                if nearest.is_some() {
                    return nearest.copied();
                }
            }
        })
    }

    /// The first or last item in a segment, or what is no segment itself.
    fn nearest_item(&self, id: Id, first: bool) -> Option<Id> {
        let node = &self[id];
        if !matches!(node.content, Content::Segment(_)) {
            return Some(id);
        }
        let inner = |&inner: &Id| self.nearest_item(inner, first);
        match first {
            true => node.children.iter().find_map(inner),
            false => node.children.iter().rev().find_map(inner),
        }
    }

    pub fn depth(&self, id: Id) -> usize {
        std::iter::successors(self.layout_parent(id), |&id| self.layout_parent(id)).count()
    }

    /// Whether one box comes before another one in the document, or is around it.
    pub fn comes_before(&self, a: Id, b: Id) -> bool {
        let path = |id| {
            let mut path: Vec<Id> =
                std::iter::successors(Some(id), |&id| self[id].parent).collect();
            path.reverse();
            path
        };
        let (a, b) = (path(a), path(b));
        let shared = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
        let (Some(first), Some(second)) = (a.get(shared), b.get(shared)) else {
            return a.len() < b.len();
        };
        let children = &self[a[shared - 1]].children;
        children.iter().find(|&id| id == first || id == second) == Some(first)
    }

    /// Drops the cached layouts that a change inside `id` makes wrong.
    pub fn invalidate(&mut self, id: Id) {
        let mut next = Some(id);
        while let Some(id) = next {
            self[id].cache.clear();
            next = self.layout_parent(id);
        }
    }

    /// Has the next emission visit `id`, through the segments around it.
    pub fn touch(&mut self, id: Id) {
        let mut next = Some(id);
        while let Some(id) = next {
            if std::mem::replace(&mut self[id].emission.touched, true) {
                break;
            }
            next = self.layout_parent(id);
            if let Some(parent) = next {
                self[parent].emission.below.push(id);
            }
        }
    }

    pub fn mark_stale(&mut self, id: Id) {
        self[id].emission.outdated = true;
        self.mark_laid_out(id);
    }

    /// Has the next emission make the fragments of a box again, for which it can
    /// go by what the layout changed.
    pub fn mark_laid_out(&mut self, id: Id) {
        self[id].emission.stale = true;
        self.touch(id);
    }

    /// The table around a cell, a row or a row group.
    pub fn table_of_cell(&self, node: &BoxNode) -> Option<Id> {
        let mut parent = node.parent?;
        while matches!(self[parent].content, Content::Part(_)) {
            parent = self[parent].parent?;
        }
        matches!(self[parent].content, Content::Table(_)).then_some(parent)
    }

    /// Whether a box is a table with collapsed borders or a cell in one.
    pub fn shares_borders(&self, node: &BoxNode) -> bool {
        let content = match self.table_of_cell(node).filter(|_| node.cell.is_some()) {
            Some(table) => &self[table].content,
            None => &node.content,
        };
        matches!(content, Content::Table(table) if table.collapsed.is_some())
    }

    pub fn mark_recolored(&mut self, id: Id) {
        self[id].emission.recolored = true;
        self.touch(id);
    }
}

impl Index<Id> for Boxes {
    type Output = BoxNode;
    fn index(&self, id: Id) -> &BoxNode {
        self.slots[usize::from(id)].as_deref().expect("a live box")
    }
}

impl IndexMut<Id> for Boxes {
    fn index_mut(&mut self, id: Id) -> &mut BoxNode {
        self.slots[usize::from(id)]
            .as_deref_mut()
            .expect("a live box")
    }
}

/// Whether content from `start` to `end` is larger than a box with this much
/// room and more. Chromium compares whole pixels.
pub(crate) fn exceeds(start: f32, end: f32, port: f32, room: f32) -> bool {
    (end.max(port) - start.min(0.0)).round() > (port + room).round()
}

impl Content {
    /// Whether a table places the boxes in this one.
    pub fn holds_cells(&self) -> bool {
        matches!(self, Self::Table(_) | Self::Part(_))
    }
}

impl BoxNode {
    /// The room that scrollbars take up which are only there for the content.
    pub fn auto_scrollbars(&self) -> taffy::Size<f32> {
        let axes = crate::scrollbars::axes(self.gutter);
        let Some(css) = self.css.as_ref().filter(|_| axes != [false; 2]) else {
            return taffy::Size::ZERO;
        };
        let stable = css.get_scrollbar_gutter().contains(ScrollbarGutter::STABLE);
        let [x, y] = self
            .used_overflow
            .unwrap_or([*css.get_overflow_x(), *css.get_overflow_y()]);
        taffy::Size {
            width: if y == Overflow::Auto && !stable {
                self.gutter.left + self.gutter.right
            } else {
                0.0
            },
            height: if x == Overflow::Auto {
                self.gutter.bottom
            } else {
                0.0
            },
        }
    }

    /// The scrollable overflow, with the transforms in the box.
    pub fn reached_overflow(&self) -> taffy::Rect<f32> {
        match &self.reach {
            Some(reach) => reach.rect,
            None => self.layout.scrollable_overflow_rect.rect(),
        }
    }

    /// How far the box scrolls. As in Chromium, less than half a pixel past an
    /// edge is nothing to scroll to.
    pub fn scrolled_overflow(&self) -> taffy::Rect<f32> {
        let mut rect = self.reached_overflow();
        if scrolls(&self.style) {
            let port = self.layout.size - self.layout.border.sum_axes();
            if !exceeds(rect.left, rect.right, port.width, 0.0) {
                rect.left = rect.left.max(0.0);
                rect.right = rect.right.min(port.width);
            }
            if !exceeds(rect.top, rect.bottom, port.height, 0.0) {
                rect.top = rect.top.max(0.0);
                rect.bottom = rect.bottom.min(port.height);
            }
        }
        rect
    }

    /// Whether this is an inline `::before` or `::after`, which transforms do
    /// not apply to.
    pub fn is_generated_inline(&self) -> bool {
        matches!(self.kind, FragmentKind::Before | FragmentKind::After)
            && self.css.as_ref().is_some_and(|css| {
                let display = css.get_display();
                display.outside() == DisplayOutside::Inline
                    && display.inside() == DisplayInside::Flow
            })
    }

    /// The baseline that aligns the box as an inline-block: the last line
    /// box's for a block container, which tables do not give it, and the
    /// first baseline for other boxes that have no last one.
    pub fn inline_block_baseline(&self, baselines: Baselines) -> Option<f32> {
        let block_container = matches!(self.content, Content::Container | Content::Segment(_))
            && matches!(
                self.style.display,
                taffy::Display::Block | taffy::Display::FlowRoot
            );
        baselines
            .last
            .or(baselines.first.filter(|_| !block_container))
    }
}

impl<'a> BoxTree<'a> {
    pub fn new(fonts: &'a mut Fonts, lines: &'a mut LineCache) -> Self {
        Self {
            boxes: Boxes::default(),
            calcs: Rc::default(),
            fonts,
            lines,
            placing: true,
            measuring: false,
            pass: 0,
            speculative: Vec::new(),
            clamped: Vec::new(),
            bordered: Vec::new(),
            transformed: Transformed::default(),
            anchors: Anchors::default(),
            clamp: None,
            counts: LayoutCounts::default(),
            ahead: None,
            foresight: None,
            lists: None,
            leaves_late: false,
            alike: Alike::default(),
            without_shortcuts: false,
            questions: Questions::default(),
            styles: Styles::default(),
            projected: Projected::default(),
        }
    }

    /// The boxes Taffy lays out in `id`: its segments, or else its children
    /// but the legend of a fieldset and the marker of a list item.
    pub fn layout_children(&self, id: Id) -> &[Id] {
        let stack = self[id].stack.as_ref();
        stack.map_or_else(|| self.split_children(id).1, |stack| &stack.top)
    }

    /// The legend of a fieldset or the marker of a list item, if `id` has one, and its other
    /// children.
    pub fn split_children(&self, id: Id) -> (&[Id], &[Id]) {
        let node = &self[id];
        let apart = node.legend.is_some() || node.has_marker;
        node.children.split_at(usize::from(apart))
    }

    /// Whether a box is the inner one of a table with captions.
    pub fn has_captions(&self, id: Id) -> bool {
        let node = &self[id];
        matches!(node.content, Content::Table(_))
            && node
                .parent
                .is_some_and(|parent| matches!(self[parent].content, Content::Captioned))
    }

    /// Lays out again what a size-only computation left in another state
    /// than the one its parent used.
    pub fn settle(&mut self) {
        // Outer boxes first, since laying one out decides what it asks the
        // boxes in it. That can measure some of those once more.
        for _ in 0..16 {
            let mut pending = Vec::new();
            for mut id in std::mem::take(&mut self.speculative) {
                let Some(node) = self.boxes.get(id) else {
                    continue;
                };
                // Only the table can move the content of a cell to its line.
                if let Some(table) = self.boxes.table_of_cell(node) {
                    self[table].cache.full = None;
                    id = table;
                } else if let Some(around) = self.clamped_around(id) {
                    // The boxes between them would not ask this one again.
                    while id != around {
                        self[id].cache.full = None;
                        id = self.boxes.layout_parent(id).expect("the clamped box");
                    }
                    self[around].cache.full = None;
                }
                pending.push((self.boxes.depth(id), usize::from(id)));
            }
            pending.sort_unstable();
            pending.dedup();
            if pending.is_empty() {
                break;
            }
            for (_, id) in pending {
                let id = Id::from(id);
                if let Some(question) = self[id].asked.clone() {
                    self.ask(id, &question);
                }
            }
        }
        self.speculative.clear();
    }

    /// Lays out boxes that were built again. The boxes above each follow only as
    /// far as one of them answers its parent differently than before. Inner boxes
    /// come first, so that each is laid out once.
    pub fn absorb(&mut self, rebuilt: &[Id]) {
        // The innermost come last, and those next to each other in the order they have in
        // memory.
        let depth = |tree: &Self, id: Id| (tree.boxes.depth(id), Reverse(usize::from(id)));
        let mut pending: BTreeMap<_, Vec<Id>> = rebuilt
            .iter()
            .map(|&id| (depth(self, id), Vec::new()))
            .collect();
        // A box that forgot an answer forgot it for all that is in it.
        let mut forgetful = FxHashSet::default();
        for &id in rebuilt {
            let around =
                |id: Id| std::iter::successors(Some(id), |&id| self.boxes.layout_parent(id));
            if let Some(last) = around(id).filter(|&id| self[id].cache.forgot).last() {
                forgetful.extend(around(id).take_while(|&id| id != last).chain([last]));
            }
        }
        while let Some(((level, Reverse(index)), mut placed_by)) = pending.pop_last() {
            let id = Id::from(index);
            let parent = self.boxes.layout_parent(id);
            let node = &mut self[id];
            let asked = node.asked.clone();
            let old = std::mem::take(&mut node.cache);
            let (offset, baselines) = (node.content_offset, node.baselines);
            // A box that takes a percentage of the height was also laid out
            // without that height, to measure it, and only the last is kept.
            // A limit by content follows the content before the box lays it out.
            let mut same = !std::mem::take(&mut node.restyled)
                && node.limits.is_none()
                && !node.escapes.percent
                && !forgetful.contains(&id)
                && node.anchored.is_none()
                && old.full.is_some();
            // A block asks about text alone in it without the floats there could be.
            same &= !(matches!(&self[id].content, Content::Inline(text) if !text.has_only_text())
                && old
                    .full
                    .as_ref()
                    .is_some_and(|full| full.question.in_block.is_none())
                && parent.is_some_and(|parent| {
                    matches!(
                        self[parent].style.display,
                        taffy::Display::Block | taffy::Display::FlowRoot
                    )
                }));
            for answer in old.sizes.iter().chain(old.full.as_deref()) {
                if !same {
                    break;
                }
                // A new out-of-flow box can have the id of one that is gone,
                // so equal answers can still leave it for a box further up.
                // The grid around a subgrid goes by what is in it as well.
                self.measuring = old
                    .full
                    .as_deref()
                    .is_some_and(|full| !std::ptr::eq(full, answer));
                same = answer.question.subgrid.is_none()
                    && self.answers_alike(id, answer)
                    && answer
                        .output
                        .oof_candidates
                        .iter()
                        .all(|candidate| self[candidate.node].asked.is_some());
            }
            self.measuring = false;
            // The last full layout only measured the box if another one was
            // built again before it, and `settle` has yet to put it back.
            if let Some(asked) = asked
                && old.full.is_some_and(|full| !full.question.is_like(&asked))
            {
                self[id].asked = Some(asked);
                self.speculative.push(id);
            }
            // The box that places an out-of-flow one is not its parent.
            placed_by.retain(|&block| block != id);
            if same && placed_by.is_empty() {
                if self[id].cell.is_some() {
                    // The table moved its content after it laid it out.
                    table::shift_content(self, id, offset);
                    self[id].baselines = baselines;
                }
                continue;
            }
            // The box that places this one asks the same as its parent, so it
            // has nothing new to learn from the same answers either.
            if !same {
                placed_by.extend(self[id].containing);
            }
            if let Some(parent) = parent {
                let key = (level - 1, Reverse(usize::from(parent)));
                pending.entry(key).or_default().append(&mut placed_by);
            }
        }
    }

    /// Has the margins of the body stay in the root element, which has this box.
    pub fn keep_margins_in(&mut self, id: Id) {
        let node = &mut self[id];
        if node.style.display == taffy::Display::Block {
            Rc::make_mut(&mut node.style).display = taffy::Display::FlowRoot;
        }
    }

    /// The style that layout takes from computed values.
    pub fn projected(&mut self, css: &Css) -> Rc<taffy::Style<style::Atom>> {
        let (_, style) = self.projected.entry(&raw const **css).or_insert_with(|| {
            let calcs = Rc::get_mut(&mut self.calcs).expect("styles are projected before layout");
            (css.clone(), Rc::new(calcs.style(css)))
        });
        Rc::clone(style)
    }

    pub fn add(
        &mut self,
        owner: NodeId,
        kind: FragmentKind,
        css: Option<Css>,
        style: impl Into<Rc<taffy::Style<style::Atom>>>,
        content: Content,
    ) -> Id {
        let style = style.into();
        let claims = if kind == FragmentKind::Viewport {
            ContainingBlockClaims::ALL
        } else {
            css.as_ref().map_or(ContainingBlockClaims::NONE, |css| {
                css::containing_block_claims(css)
            })
        };
        let css_of_style = css
            .as_ref()
            .filter(|_| !matches!(content, Content::Inline(_)));
        let key = (css_of_style.map(|css| &raw const **css), kind as u8);
        let (_, shared) = self
            .styles
            .entry(key)
            .or_insert_with(|| (css_of_style.cloned(), Rc::clone(&style)));
        if !Rc::ptr_eq(shared, &style) && **shared != *style {
            *shared = style;
        }
        let style = Rc::clone(shared);
        let clamps = css
            .as_ref()
            .filter(|_| matches!(content, Content::Container))
            .and_then(lines_shown);
        let limits = css.as_ref().and_then(|css| Limits::of(css, &content));
        self.boxes.has_limits |= limits.is_some();
        let epoch = self.boxes.epoch;
        self.boxes.insert(BoxNode {
            owner,
            kind,
            css,
            style,
            content,
            children: Vec::new(),
            hoisted: Vec::new(),
            parent: None,
            segment: None,
            rare: (clamps.is_some() || limits.is_some()).then(|| {
                Box::new(RareParts {
                    clamps,
                    limits,
                    ..RareParts::EMPTY
                })
            }),
            escapes: Escapes::default(),
            containing: None,
            moves_children: false,
            floats_pass_line: false,
            layout: Layout::new(),
            flow: taffy::Rect::ZERO,
            cache: Results::default(),
            asked: None,
            baselines: Baselines::NONE,
            open_height: false,
            without_ratio: false,
            is_fieldset: false,
            claims,
            in_top_layer: false,
            content_offset: 0.0,
            anonymous: false,
            in_inline: false,
            restyled: false,
            has_marker: false,
            footing: Footing::default(),
            epoch,
            built: epoch,
            fresh: true,
            emission: Emission {
                stale: true,
                ..Emission::default()
            },
        })
    }
}

impl Index<Id> for BoxTree<'_> {
    type Output = BoxNode;
    fn index(&self, id: Id) -> &BoxNode {
        &self.boxes[id]
    }
}

impl IndexMut<Id> for BoxTree<'_> {
    fn index_mut(&mut self, id: Id) -> &mut BoxNode {
        &mut self.boxes[id]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page has several of them for each paragraph. A part that few boxes have
    /// goes into [`RareParts`].
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_box_stays_within_its_size_budget() {
        let size = std::mem::size_of::<BoxNode>();
        assert!(size <= 480, "BoxNode is {size} bytes; the budget is 480");
    }
}
