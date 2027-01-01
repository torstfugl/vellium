// SPDX-License-Identifier: MIT
//! How far boxes scroll. Taffy counts a relative box only where it moves to,
//! so what a scroll container has in it is added up here after its layout.
//!
//! Taffy also lays boxes out without their transforms. Where there are some,
//! this adds up again how far the boxes around them reach, from the boxes that
//! an update touched and only as far up as something changes.
use std::collections::{HashMap, HashSet};

use taffy::{
    CollapsibleMarginSet, DetailedGridTracksInfo, DetailedLayoutInfo, LayoutOutput, Point, Rect,
    ResolveOrZero, ScrollableOverflow, Size,
};
use vellium_types::fragment::FragmentKind;

use crate::{
    Id,
    paint::effects,
    stacks::{Segment, contribution, overflow_contribution},
    tree::{BoxNode, BoxTree, Content},
};

/// Where the boxes laid out so far on one level end.
pub(crate) struct FlowEnd {
    /// The end of the last one that margins do not collapse through.
    pub edge: f32,
    margins: CollapsibleMarginSet,
}

impl FlowEnd {
    pub fn new(edge: f32) -> Self {
        Self {
            edge,
            margins: CollapsibleMarginSet::ZERO,
        }
    }

    /// Goes past a box that starts at `top`, and returns the end of its
    /// margins with all that collapse with them.
    fn pass(&mut self, node: &BoxNode, top: f32) -> f32 {
        let height = node.layout.size.height;
        let full = node.cache.full.as_ref().map(|full| &full.output);
        let margins = full
            .map_or(CollapsibleMarginSet::ZERO, |full| full.bottom_margin)
            .collapse_with_margin(node.layout.margin.bottom);
        if let Some(full) = full.filter(|full| full.margins_can_collapse_through) {
            self.margins = self
                .margins
                .collapse_with_set(margins)
                .collapse_with_set(full.top_margin)
                .collapse_with_margin(node.layout.margin.top);
            return self.edge + self.margins.resolve();
        }
        self.edge = top + height;
        self.margins = margins;
        self.edge + margins.resolve().max(-height)
    }
}

/// The boxes with a transform.
#[derive(Debug, Default)]
pub(crate) struct Transformed {
    boxes: HashSet<Id>,
    /// Whether some box still can have a reach from the last update.
    followed: bool,
}

impl Transformed {
    pub fn note(&mut self, id: Id, node: &BoxNode) {
        if is_transformed(node) {
            self.boxes.insert(id);
        } else {
            self.forget(id);
        }
    }

    pub fn forget(&mut self, id: Id) {
        if !self.boxes.is_empty() {
            self.boxes.remove(&id);
        }
    }
}

/// How far a box with transforms in it reaches.
#[derive(Debug)]
pub(crate) struct Reach {
    /// The scrollable overflow, in the space Taffy has it in.
    pub rect: Rect<f32>,
    /// The part from what transforms do not change.
    plain: Rect<f32>,
    /// The boxes they do change.
    pub changing: Vec<Id>,
}

/// Transforms do not apply to lines, segments and inline boxes.
pub(crate) fn is_transformed(node: &BoxNode) -> bool {
    !matches!(
        node.content,
        Content::Inline(_) | Content::InlineEdge(_) | Content::InlineMark(_) | Content::Segment(_)
    ) && !node.anonymous
        && !node.is_generated_inline()
        && node
            .css
            .as_ref()
            .is_some_and(|css| effects::has_transform(css))
}

/// Adds up areas in the space of a box's padding edge.
struct Sum {
    rect: Rect<f32>,
    /// What has nothing inside these is where the box cannot scroll to.
    limits: Rect<f32>,
    /// Whether the box is a scroll container.
    scrolls: bool,
    /// Whether boxes count where their transforms show them.
    transforms: bool,
}

impl Sum {
    fn reaches(&self, rect: Rect<f32>) -> bool {
        let limits = self.limits;
        rect.right > limits.left
            && rect.left < limits.right
            && rect.bottom > limits.top
            && rect.top < limits.bottom
    }

    fn add(&mut self, rect: Rect<f32>) {
        if rect.right > rect.left && rect.bottom > rect.top && self.reaches(rect) {
            self.rect = self.rect.union(rect);
        }
    }

    /// What a scroll container with this much room scrolls to.
    fn scrolled(&self, size: Size<f32>) -> Rect<f32> {
        let (rect, limits) = (self.rect, self.limits);
        let rect = Rect {
            left: rect.left.max(limits.left),
            right: rect.right.min(limits.right),
            top: rect.top.max(limits.top),
            bottom: rect.bottom.min(limits.bottom),
        };
        let all = rect.union(Rect {
            right: size.width,
            bottom: size.height,
            ..Rect::ZERO
        });
        // Boxes with no height do not make one with none scroll sideways.
        if all.right > all.left && all.bottom > all.top {
            rect
        } else {
            Rect::ZERO
        }
    }

    /// Adds the boxes of a segment without transforms, if all are in reach.
    fn add_segment(&mut self, segment: &Segment, at: Point<f32>) -> bool {
        if !self.reaches(moved(segment.near, at)) {
            return false;
        }
        self.rect = self.rect.union(moved(segment.far, at));
        true
    }
}

const NOTHING: Rect<f32> = Rect {
    left: f32::INFINITY,
    right: f32::NEG_INFINITY,
    top: f32::INFINITY,
    bottom: f32::NEG_INFINITY,
};

const EVERYWHERE: Rect<f32> = Rect {
    left: f32::NEG_INFINITY,
    right: f32::INFINITY,
    top: f32::NEG_INFINITY,
    bottom: f32::INFINITY,
};

/// Where a scroll container with this much room inside its borders can scroll
/// to, `reversed` in the axes in which it scrolls back from its end.
fn reachable(size: Size<f32>, reversed: Point<bool>) -> Rect<f32> {
    let mut limits = EVERYWHERE;
    if reversed.x {
        limits.right = size.width;
    } else {
        limits.left = 0.0;
    }
    if reversed.y {
        limits.bottom = size.height;
    } else {
        limits.top = 0.0;
    }
    limits
}

pub(crate) fn scrolls(style: &taffy::Style<style::Atom>) -> bool {
    style.overflow.x.is_scroll_container() || style.overflow.y.is_scroll_container()
}

pub(crate) fn moved(rect: Rect<f32>, by: Point<f32>) -> Rect<f32> {
    Rect {
        left: rect.left + by.x,
        right: rect.right + by.x,
        top: rect.top + by.y,
        bottom: rect.bottom + by.y,
    }
}

impl BoxTree<'_> {
    /// Sets how far a scroll container scrolls, right after its layout. This
    /// leaves out transforms and the boxes that are not in the flow.
    pub fn measure_scrolled(&mut self, id: Id, basis: Option<f32>, output: &mut LayoutOutput) {
        let style = &self[id].style;
        if !scrolls(style) {
            return;
        }
        let resolve = |calc, basis| self.calcs.resolve(calc, basis);
        let padding = style.padding.resolve_or_zero(basis, resolve);
        let border = style.border.resolve_or_zero(basis, resolve);
        let size = (output.size - border.sum_axes()).map(|size| size.max(0.0));
        let reversed = output.scrollable_overflow_rect.is_reversed();
        let origin = Point {
            x: -border.left,
            y: -border.top,
        };
        let flow = self.flow(id, origin, size, padding, reversed);
        let mut sum = Sum {
            rect: flow,
            limits: reachable(size, reversed),
            scrolls: true,
            transforms: false,
        };
        for &child in self.layout_children(id) {
            if self.in_flow(child) {
                self.add_reach(child, origin, &mut sum);
            }
        }
        output.scrollable_overflow_rect = ScrollableOverflow::new(sum.scrolled(size), reversed);
        self[id].flow = flow;
    }

    /// Where the contents in the flow end, with the padding after them, from the edge of
    /// the padding.
    pub fn flow_end(&self, id: Id, basis: Option<f32>, output: &LayoutOutput) -> f32 {
        let style = &self[id].style;
        let resolve = |calc, basis| self.calcs.resolve(calc, basis);
        let padding = style.padding.resolve_or_zero(basis, resolve);
        let border = style.border.resolve_or_zero(basis, resolve);
        let size = (output.size - border.sum_axes()).map(|size| size.max(0.0));
        let origin = Point {
            x: -border.left,
            y: -border.top,
        };
        let reversed = output.scrollable_overflow_rect.is_reversed();
        self.flow(id, origin, size, padding, reversed).bottom
    }

    fn in_flow(&self, id: Id) -> bool {
        let style = &self[id].style;
        !style.position.is_out_of_flow() && style.display != taffy::Display::None
    }

    /// How far the margin boxes in a scroll container or the tracks of a grid
    /// reach, with the padding after them.
    fn flow(
        &self,
        id: Id,
        origin: Point<f32>,
        size: Size<f32>,
        padding: Rect<f32>,
        reversed: Point<bool>,
    ) -> Rect<f32> {
        let mut edges = NOTHING;
        if let DetailedLayoutInfo::Grid(grid) = &self[id].details
            && self[id].style.display == taffy::Display::Grid
        {
            // Its tracks count, whatever is in them.
            let ends = |axis: &DetailedGridTracksInfo<_>| {
                let tracks = axis.positions.iter();
                let lines = tracks.flat_map(|track| [track.start, track.end]);
                lines
                    .chain(axis.empty_axis_line)
                    .fold([f32::INFINITY, f32::NEG_INFINITY], |[start, end], line| {
                        [start.min(line), end.max(line)]
                    })
            };
            [edges.left, edges.right] = ends(&grid.columns);
            [edges.top, edges.bottom] = ends(&grid.rows);
        } else {
            let mut end = FlowEnd::new(padding.top - origin.y);
            let mut in_flow = self
                .layout_children(id)
                .iter()
                .copied()
                .filter(|&child| self.in_flow(child));
            for child in in_flow.clone() {
                edges = edges.union(self.margin_box(child, id, &mut end));
            }
            // In a box with only text, the padding comes after the text also
            // where that sticks out.
            if let (Some(child), None) = (in_flow.next(), in_flow.next())
                && let Content::Inline(inline) = &self[child].content
            {
                let width = inline.text_width();
                edges.right = edges.right.max(edges.left + width);
                edges.left = edges.left.min(edges.right - width);
            }
        }
        let edges = moved(edges, origin);
        let mut rect = Rect {
            bottom: padding.bottom,
            ..Rect::ZERO
        };
        if self[id].style.direction.is_rtl() {
            rect.left = (size.width - padding.left).min(0.0);
            rect.right = size.width;
        } else {
            rect.right = padding.right;
        }
        if reversed.x {
            rect.left = rect.left.min(edges.left - padding.left);
        } else {
            rect.right = rect.right.max(edges.right + padding.right);
        }
        if reversed.y {
            rect.top = rect.top.min(edges.top - padding.top);
        } else {
            rect.bottom = rect.bottom.max(edges.bottom + padding.bottom);
        }
        rect
    }

    /// The margin box of a box in `around` before it moves as a relative one, or
    /// the furthest edges of those in a segment. `end` is where the boxes
    /// before it end.
    pub fn margin_box(&self, id: Id, around: Id, end: &mut FlowEnd) -> Rect<f32> {
        let node = &self[id];
        let Size { width, height } = node.layout.size;
        let margin = node.layout.margin;
        let at = self.flow_origin(id, around);
        let mut bottom = if node.style.float.is_floated() {
            at.y + height + margin.bottom.max(-height)
        } else {
            end.pass(node, at.y)
        };
        // Beside blocks, text after the last line that a clamped box shows is
        // only as high as its first line.
        let is_alone = || {
            let mut others = self.layout_children(around).iter();
            !self.is_segment(around)
                && others.all(|&other| other == id || self[other].style.float.is_floated())
        };
        if let Content::Inline(inline) = &node.content
            && let Some(height) = inline.full_height
            && is_alone()
        {
            bottom = bottom.max(at.y + height);
        }
        if let Content::Segment(segment) = &node.content {
            return moved(segment.margins, at);
        }
        Rect {
            left: at.x - margin.left.max(-width),
            right: at.x + width + margin.right.max(-width),
            top: at.y - margin.top.max(-height),
            bottom,
        }
    }

    /// Where a box in `around` is before it moves as a relative one.
    fn flow_origin(&self, id: Id, around: Id) -> Point<f32> {
        let node = &self[id];
        let basis = node
            .asked
            .as_ref()
            .map_or(Size::NONE, |asked| asked.input.parent_size);
        let rtl = self[around].style.direction.is_rtl();
        let by = crate::relative_offset(&node.style, basis, rtl, &self.calcs);
        Point {
            x: node.layout.location.x - by.x,
            y: node.layout.location.y - by.y,
        }
    }

    /// Brings the reach of the boxes that this update touched up to date.
    pub fn follow_transforms(&mut self, root: Id) {
        let any = !self.transformed.boxes.is_empty();
        if any || self.transformed.followed {
            self.follow(root, &mut HashMap::new());
            self.transformed.followed = any;
        }
    }

    /// Goes into the touched boxes in `id` first. `changed` has those with a
    /// box in them that now reaches elsewhere, and whether transforms start or
    /// stop to change one.
    fn follow(&mut self, id: Id, changed: &mut HashMap<Id, bool>) {
        let stale = self[id].emission.stale;
        // The legend of a fieldset or the marker of a list item is among the others.
        let apart = self.split_children(id).0.len();
        let count = |tree: &Self| match stale {
            true => apart + tree.layout_children(id).len(),
            false => tree[id].emission.below.len(),
        };
        for index in 0..count(self) {
            let child = match stale {
                true if index < apart => self.split_children(id).0[index],
                true => self.layout_children(id)[index - apart],
                false => self[id].emission.below[index],
            };
            if self
                .boxes
                .get(child)
                .is_some_and(|child| child.emission.stale || child.emission.touched)
            {
                self.follow(child, changed);
            }
        }
        let changed_in = changed.remove(&id);
        if changed_in.is_none() && !stale {
            return;
        }
        let old = self[id].rare.as_mut().and_then(|rare| rare.reach.take());
        let old_rect = old.as_ref().map(|old| old.rect);
        let known = old.filter(|_| !stale && changed_in == Some(false));
        let reach = self.reach_with_transforms(id, known);
        let node = &mut self[id];
        node.emission.reached |= reach.as_ref().map(|reach| reach.rect) != old_rect;
        if reach.is_some() {
            node.reach = reach;
        }
        let shown = self.shown(id);
        let node = &mut self[id];
        if node.shown != shown {
            let switches = node.shown.is_some() != shown.is_some();
            node.shown = shown;
            if let Some(around) = node.containing.or_else(|| self.boxes.layout_parent(id)) {
                *changed.entry(around).or_default() |= switches;
            }
        }
    }

    /// The area a box adds to the one around it, from its border box origin,
    /// where that is not what Taffy has.
    fn shown(&self, id: Id) -> Option<Rect<f32>> {
        let node = &self[id];
        if matches!(node.content, Content::Segment(_)) {
            return node.reach.as_ref().map(|reach| reach.rect);
        }
        let transformed = is_transformed(node);
        if !transformed && node.reach.is_none() {
            return None;
        }
        let area = contribution(node, node.reached_overflow());
        let size = node.layout.size;
        let css = node.css.as_ref().filter(|_| transformed);
        Some(css.map_or(area, |css| {
            let border = vellium_types::Size {
                width: size.width,
                height: size.height,
            };
            effects::transformed(css, border, area)
        }))
    }

    /// The boxes `id` placed that are not on its level of the tree.
    fn placed_in(&self, id: Id) -> impl Iterator<Item = Id> {
        let viewport = self[id].kind == FragmentKind::Viewport;
        self[id].hoisted.iter().copied().filter(move |&child| {
            self.boxes.get(child).is_some_and(|node| {
                node.containing == Some(id)
                    && !(viewport && node.style.position == taffy::Position::Fixed)
            })
        })
    }

    /// How far a box with transforms in it reaches, and `None` for others.
    /// `known` is the last answer, if the same boxes still make a difference.
    fn reach_with_transforms(&self, id: Id, known: Option<Box<Reach>>) -> Option<Box<Reach>> {
        let node = &self[id];
        let marker = self.split_children(id).0.iter().filter(|_| node.has_marker);
        let on_level = marker.chain(self.layout_children(id)).copied();
        let all = || {
            let in_flow = on_level.clone().filter(|&child| self.in_flow(child));
            in_flow.chain(self.placed_in(id))
        };
        if known.is_none() && !all().any(|child| self[child].shown.is_some()) {
            return None;
        }
        let layout = &node.layout;
        let scrolls = scrolls(&node.style);
        let rtl = node.style.direction.is_rtl();
        let size = (layout.size - layout.border.sum_axes()).map(|size| size.max(0.0));
        let mut sum = Sum {
            rect: Rect::ZERO,
            limits: EVERYWHERE,
            scrolls: false,
            transforms: true,
        };
        let mut origin = Point {
            x: -layout.border.left,
            y: -layout.border.top,
        };
        match &node.content {
            Content::Inline(inline) => {
                sum.rect = inline.plain_reach;
                let [left, right] = self.reach(id, inline.basis).limits;
                sum.limits.left = left;
                sum.limits.right = right;
            }
            Content::Segment(_) => {
                sum.rect = NOTHING;
                origin = Point::ZERO;
            }
            Content::Container | Content::Table(_) | Content::Captioned | Content::Part(_) => {
                if scrolls {
                    sum.limits = reachable(size, layout.scrollable_overflow_rect.is_reversed());
                }
                if matches!(node.content, Content::Container) {
                    sum.scrolls = scrolls;
                    if scrolls {
                        sum.rect = node.flow;
                    } else if rtl {
                        sum.rect.right = size.width;
                    }
                }
            }
            Content::Replaced(..)
            | Content::Control(_)
            | Content::Column(_)
            | Content::InlineEdge(_)
            | Content::InlineMark(_) => return None,
        }
        let mut reach = known.unwrap_or_else(|| {
            let mut changing = Vec::new();
            for child in all() {
                if self[child].shown.is_some() {
                    changing.push(child);
                } else {
                    self.add_reach(child, origin, &mut sum);
                }
            }
            Box::new(Reach {
                rect: Rect::ZERO,
                plain: sum.rect,
                changing,
            })
        });
        sum.rect = reach.plain;
        for &child in &reach.changing {
            self.add_reach(child, origin, &mut sum);
        }
        reach.rect = match scrolls {
            true => sum.scrolled(size),
            false => sum.rect,
        };
        Some(reach)
    }

    /// Adds the area of a box that is `origin` away from its border box.
    fn add_reach(&self, id: Id, origin: Point<f32>, sum: &mut Sum) {
        let node = &self[id];
        let at = Point {
            x: origin.x + node.layout.location.x,
            y: origin.y + node.layout.location.y,
        };
        if matches!(
            node.content,
            Content::InlineEdge(_) | Content::InlineMark(_)
        ) {
            return;
        }
        let shown = node.shown.filter(|_| sum.transforms);
        if let Content::Segment(segment) = &node.content
            && sum.scrolls
        {
            // What a scroll container cannot reach is up to each box.
            if shown.is_some() || !sum.add_segment(segment, at) {
                for &child in &node.children {
                    self.add_reach(child, at, sum);
                }
            }
            return;
        }
        let Some(area) = shown.or_else(|| overflow_contribution(node)) else {
            return;
        };
        sum.add(moved(area, at));
        if !node.movers.is_empty() {
            let by = self.moved_by(id);
            sum.add(moved(
                area,
                Point {
                    x: at.x + by.x,
                    y: at.y + by.y,
                },
            ));
        }
    }
}
