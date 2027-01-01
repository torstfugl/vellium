// SPDX-License-Identifier: MIT
//! Reserve physical scrollbar gutters before fragments are emitted.
use std::rc::Rc;

mod appearance;
mod held;
mod probe;

use style::{
    selector_parser::{PseudoElement, ScrollbarState},
    values::{
        generics::ui::ScrollbarColor,
        specified::{box_::ScrollbarGutter, ui::ScrollbarWidth},
    },
};
use taffy::{
    AvailableSpace, BoxSizing, Dimension, LengthPercentage, ResolveOrZero,
    style::ExpandedLengthPercentage,
};
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_types::{
    NodeId, Size,
    engine::ScrollbarTheme,
    fragment::{Edges, FragmentKind},
};

use crate::{
    Id,
    css::{
        length_of_max, length_of_size,
        stylo::{CSSPixelLength, FlexBasis, MaxSize, Overflow, Size as CssSize},
    },
    tree::{BoxNode, BoxTree, Boxes, Content, exceeds},
};
use rustc_hash::{FxHashMap, FxHashSet};

/// The size of a scrollbar that has no room, which tells it from none.
const LEAST: f32 = 1.0 / 1024.0;

fn constrained_size(
    size: &CssSize,
    min: &CssSize,
    max: &MaxSize,
    basis: Option<f32>,
    auto: f32,
) -> f32 {
    let resolve = |value: &crate::css::stylo::LengthPercentage| {
        value
            .to_length()
            .map(|px| px.px())
            .or_else(|| basis.map(|basis| value.resolve(CSSPixelLength::new(basis)).px()))
    };
    let length = |size| length_of_size(size).and_then(|value| resolve(&value));
    let max = length_of_max(max).and_then(|value| resolve(&value));
    length(size)
        .unwrap_or(auto)
        .min(max.unwrap_or(f32::INFINITY))
        .max(length(min).unwrap_or(0.0))
}

fn thickness(
    document: &Document,
    cascade: &Cascade<'_>,
    css: &crate::Css,
    owner: NodeId,
    theme: ScrollbarTheme,
    viewport: bool,
) -> (f32, f32, bool) {
    debug_assert!(document.reads_lazy_pseudos(owner, css));
    let width = *css.get_scrollbar_width();
    if width == ScrollbarWidth::None {
        return (0.0, 0.0, false);
    }
    let standard = theme.gutter(width == ScrollbarWidth::Thin);
    // Chromium selects custom scrollbars from rules matching the base
    // part before it instantiates either axis or gives it state.
    let custom = !(viewport && theme == ScrollbarTheme::MacOverlay)
        && width == ScrollbarWidth::Auto
        && matches!(css.get_scrollbar_color(), ScrollbarColor::Auto)
        && cascade
            .scrollbar_style(document, owner, &PseudoElement::WebkitScrollbar, &[])
            .is_some();
    let thickness = |axis| {
        if !custom {
            return standard;
        }
        let Some(part) = cascade.scrollbar_style(
            document,
            owner,
            &PseudoElement::WebkitScrollbar,
            &[axis, ScrollbarState::Enabled],
        ) else {
            return standard;
        };
        if part.get_display().is_none() {
            return 0.0;
        }
        let pos = part.get_position();
        let (size, min, max) = if axis == ScrollbarState::Vertical {
            (&pos.width, &pos.min_width, &pos.max_width)
        } else {
            (&pos.height, &pos.min_height, &pos.max_height)
        };
        // Blink resolves scrollbar part percentages with a zero basis.
        let auto = if theme == ScrollbarTheme::MacOverlay {
            16.0
        } else {
            standard
        };
        constrained_size(size, min, max, Some(0.0), auto).trunc()
    };
    let vertical = thickness(ScrollbarState::Vertical);
    let horizontal = thickness(ScrollbarState::Horizontal);
    (vertical, horizontal, custom)
}

fn viewport_part_owner(
    document: &Document,
    cascade: &Cascade<'_>,
    element: NodeId,
    body: Option<NodeId>,
) -> NodeId {
    body.filter(|&id| {
        cascade
            .scrollbar_style(document, id, &PseudoElement::WebkitScrollbar, &[])
            .is_some()
    })
    .unwrap_or(element)
}

pub(crate) fn viewport_unit_gutter(
    document: &Document,
    cascade: &Cascade<'_>,
    theme: ScrollbarTheme,
) -> Size {
    let Some(&element) = document
        .children(document.root())
        .unwrap_or_default()
        .iter()
        .find(|&&id| document.computed_style(id).is_some())
    else {
        return Size::default();
    };
    let css = document.computed_style(element).unwrap();
    let stable = css.get_scrollbar_gutter().contains(ScrollbarGutter::STABLE);
    let vertical = stable || *css.get_overflow_y() == Overflow::Scroll;
    let horizontal = *css.get_overflow_x() == Overflow::Scroll;
    if !vertical && !horizontal {
        return Size::default();
    }
    let body = document
        .children(element)
        .unwrap_or_default()
        .iter()
        .copied()
        .find(|&id| document.html_element(id) == Some("body"));
    let owner = viewport_part_owner(document, cascade, element, body);
    let (width, height, _) = thickness(document, cascade, &css, owner, theme, true);
    Size {
        width: if vertical {
            if css
                .get_scrollbar_gutter()
                .contains(ScrollbarGutter::BOTH_EDGES)
            {
                2.0 * width
            } else {
                width
            }
        } else {
            0.0
        },
        height: if horizontal { height } else { 0.0 },
    }
}

/// Which axes of a box have a scrollbar, the horizontal one first.
pub(crate) type Axes = [bool; 2];

pub(crate) fn axes(gutter: Edges<f32>) -> Axes {
    [gutter.bottom > 0.0, gutter.left > 0.0 || gutter.right > 0.0]
}

/// The scrollbars that boxes had before an update.
#[derive(Debug, Default)]
pub(crate) struct Carried {
    /// Those of the boxes that are gone, by element and kind of fragment. The
    /// element can have another box now.
    pub gone: FxHashMap<(NodeId, u8), Axes>,
    /// Elements that came to another place or have a new `display`. Like
    /// Chromium, they and all in them start without scrollbars.
    pub reset: FxHashSet<NodeId>,
}

impl Carried {
    pub fn new(bars: impl IntoIterator<Item = (NodeId, FragmentKind, Axes)>) -> Self {
        Self {
            gone: bars
                .into_iter()
                .map(|(owner, kind, axes)| ((owner, kind as u8), axes))
                .collect(),
            reset: FxHashSet::default(),
        }
    }

    fn resets(&self, document: &Document, owner: NodeId) -> bool {
        !self.reset.is_empty()
            && std::iter::successors(Some(owner), |&node| document.flat_parent(node))
                .any(|node| self.reset.contains(&node))
    }
}

/// The scroll containers among the boxes.
#[derive(Debug, Default)]
pub(crate) struct Bars(FxHashMap<Id, Candidate>);

impl Bars {
    pub fn remove(&mut self, id: Id) {
        self.0.remove(&id);
    }

    /// Notes the new style of a box that keeps its scrollbars.
    pub fn restyle(&mut self, id: Id, css: &crate::Css) {
        if let Some(bar) = self.0.get_mut(&id) {
            bar.css = css.clone();
        }
    }

    /// Whether the rules for the scrollbars of an element apply to one of
    /// these, or can from now on.
    pub fn are_styled_by(
        &self,
        document: &Document,
        cascade: &Cascade<'_>,
        element: NodeId,
    ) -> bool {
        self.0
            .values()
            .any(|bar| bar.owner == element && bar.custom)
            || cascade
                .scrollbar_style(document, element, &PseudoElement::WebkitScrollbar, &[])
                .is_some()
    }
}

#[derive(Debug)]
struct Candidate {
    owner: NodeId,
    css: crate::Css,
    custom: bool,
    id: Id,
    border: taffy::Rect<LengthPercentage>,
    box_sizing: BoxSizing,
    vertical: f32,
    horizontal: f32,
    both_edges: bool,
    stable: bool,
    overflow: [Overflow; 2],
    /// Whether an `auto` scrollbar stays only because the content does not fit
    /// without it. Something in the box can end that and still answer the same
    /// beside the scrollbar, so that the box itself is not laid out.
    loose: bool,
}

fn is_rtl(node: &BoxNode) -> bool {
    node.kind != FragmentKind::Viewport && node.style.direction.is_rtl()
}

impl Candidate {
    fn new(
        id: Id,
        node: &BoxNode,
        document: &Document,
        cascade: &Cascade<'_>,
        theme: ScrollbarTheme,
        viewport: Option<&(crate::Css, NodeId)>,
    ) -> Option<Self> {
        use crate::controls::Kind;
        let (css, owner) = viewport.map_or_else(
            || node.css.as_ref().map(|css| (css, node.owner)),
            |(css, owner)| Some((css, *owner)),
        )?;
        if node.anonymous
            || !match &node.content {
                Content::Container => true,
                Content::Control(control) => control.kind == Kind::Multiline,
                _ => false,
            }
        {
            return None;
        }
        let [x, y] = node
            .used_overflow
            .unwrap_or([*css.get_overflow_x(), *css.get_overflow_y()]);
        let stable = css.get_scrollbar_gutter().contains(ScrollbarGutter::STABLE);
        let eligible = |axis| matches!(axis, Overflow::Auto | Overflow::Scroll);
        if !(eligible(x) || eligible(y) || stable && y == Overflow::Hidden) {
            return None;
        }
        let (vertical, horizontal, custom) =
            thickness(document, cascade, css, owner, theme, viewport.is_some());
        (vertical > 0.0
            || horizontal > 0.0
            || (theme == ScrollbarTheme::MacOverlay
                && !custom
                && *css.get_scrollbar_width() != ScrollbarWidth::None))
            .then(|| Self {
                owner,
                css: css.clone(),
                custom,
                id,
                stable,
                overflow: [x, y],
                border: node.style.border,
                box_sizing: node.style.box_sizing,
                vertical,
                horizontal,
                both_edges: css
                    .get_scrollbar_gutter()
                    .contains(ScrollbarGutter::BOTH_EDGES),
                loose: false,
            })
    }

    /// Whether an `auto` scrollbar is there for content that fits beside it.
    fn is_loose(&self, tree: &BoxTree<'_>) -> bool {
        let [horizontal, vertical] = axes(tree[self.id].gutter);
        let [taller, wider] = self.overflows(tree, Size::default());
        let [x, y] = self.overflow;
        !self.stable
            && (vertical && !taller && y == Overflow::Auto
                || horizontal && !wider && x == Overflow::Auto)
    }

    /// The gutters the box needs, with an `auto` scrollbar on the axes in
    /// `kept` in any case.
    fn edges(&self, tree: &BoxTree<'_>, viewport: Size, measure: bool, kept: Axes) -> Edges<f32> {
        let node = &tree[self.id];
        let [x, y] = self.overflow;
        let layout = &node.layout;
        let port = layout.size - layout.border.sum_axes();
        let [taller, wider] = if measure {
            // Chromium counts a gutter without a scrollbar in it as room.
            let empty = if self.stable && y.is_scrollable() {
                let bar = y == Overflow::Scroll
                    || y == Overflow::Auto && self.overflows(tree, Size::default())[0];
                let gutters = node.gutter.left + node.gutter.right;
                gutters - if bar { self.vertical } else { 0.0 }
            } else {
                0.0
            };
            self.overflows(
                tree,
                Size {
                    width: empty.max(0.0),
                    height: 0.0,
                },
            )
        } else {
            [false; 2]
        };
        let vertical = y == Overflow::Scroll
            || self.stable && y.is_scrollable()
            || y == Overflow::Auto && (kept[1] || taller);
        let horizontal = x == Overflow::Scroll || x == Overflow::Auto && (kept[0] || wider);
        // What the border and the padding leave of the box, and which scrollbars
        // the box had room for when it got that size.
        let reserved = node.gutter;
        let padding = layout.padding.sum_axes();
        let room_x = port.width - padding.width + reserved.left + reserved.right;
        let room_y = port.height - padding.height + reserved.bottom;
        let had = axes(reserved).map(|had| had && measure);
        // As in Chromium, a scrollbar that is larger than the box brings the
        // other one with it.
        let scrolls = y == Overflow::Scroll || y == Overflow::Auto && (kept[1] || taller);
        let vertical =
            vertical || y == Overflow::Auto && horizontal && had[0] && room_y < self.horizontal;
        let horizontal =
            horizontal || x == Overflow::Auto && scrolls && had[1] && room_x < self.vertical;
        let rtl = is_rtl(node);
        let mut edges = Edges::default();
        if vertical {
            if rtl || self.both_edges {
                edges.left = self.vertical;
            }
            if !rtl || self.both_edges {
                edges.right = self.vertical;
            }
        }
        if horizontal {
            edges.bottom = self.horizontal;
        }
        let Some(css) = &node.css else {
            let Size { width, height } = viewport;
            let inline = width / if self.both_edges { 2.0 } else { 1.0 };
            edges.left = edges.left.min(inline);
            edges.right = edges.right.min(inline);
            edges.bottom = edges.bottom.min(height);
            return edges;
        };
        // A box can be smaller than its scrollbars. They get what its border
        // leaves then, and as in Chromium its padding only from the width. Two
        // at the sides share it.
        let resolve = |handle, basis| tree.calcs.resolve(handle, basis);
        let around = self.border.resolve_or_zero(None, resolve).sum_axes();
        let inside = node.style.padding.resolve_or_zero(None, resolve).sum_axes();
        let pos = css.get_position();
        let is_border_box = node.style.box_sizing == BoxSizing::BorderBox;
        // One that comes has its full size at first, as the box can grow with
        // it, but none in a box without any.
        let limit_x = if had[1] {
            room_x.max(LEAST)
        } else if measure && room_x + padding.width <= 0.0 {
            0.0
        } else {
            let width = constrained_size(
                &pos.width,
                &pos.min_width,
                &pos.max_width,
                None,
                f32::INFINITY,
            );
            width
                - if is_border_box {
                    around.width + inside.width
                } else {
                    0.0
                }
        };
        let limit_y = if had[0] {
            (room_y + padding.height).max(LEAST)
        } else if measure && room_y + padding.height <= 0.0 {
            0.0
        } else {
            let height = constrained_size(
                &pos.height,
                &pos.min_height,
                &pos.max_height,
                None,
                f32::INFINITY,
            );
            height
                + if is_border_box {
                    -around.height
                } else {
                    inside.height
                }
        };
        let per_edge = limit_x.max(0.0) / if self.both_edges { 2.0 } else { 1.0 };
        edges.left = edges.left.min(per_edge);
        edges.right = edges.right.min(per_edge);
        edges.bottom = edges.bottom.min(limit_y.max(0.0));
        edges
    }

    /// Whether the content is taller and wider than the box with this much
    /// more room.
    fn overflows(&self, tree: &BoxTree<'_>, room: Size) -> [bool; 2] {
        let rect = tree[self.id].reached_overflow();
        let layout = &tree[self.id].layout;
        let port = layout.size - layout.border.sum_axes();
        [
            exceeds(rect.top, rect.bottom, port.height, room.height),
            exceeds(rect.left, rect.right, port.width, room.width),
        ]
    }

    /// Whether the box has two `auto` scrollbars and room for its content
    /// where they are. Each is only there for the other one then.
    fn fits_without_both(&self, tree: &BoxTree<'_>) -> bool {
        let node = &tree[self.id];
        if axes(node.gutter) != [true; 2] || self.overflow != [Overflow::Auto; 2] {
            return false;
        }
        // Chromium compares whole pixels when it adds one, but not here.
        let rect = node.reached_overflow();
        let port = node.layout.size - node.layout.border.sum_axes();
        let fits = |start: f32, end: f32, port: f32, room: f32| {
            end.max(port) - start.min(0.0) <= port + room + 0.001
        };
        fits(
            rect.left,
            rect.right,
            port.width,
            node.gutter.left + node.gutter.right,
        ) && fits(rect.top, rect.bottom, port.height, node.gutter.bottom)
    }

    /// Makes room for the scrollbars. Those that the box is too small for have their
    /// full size when its content is measured, as it has no size then.
    fn apply(&self, tree: &mut BoxTree<'_>, edges: Edges<f32>) {
        let whole = |edge: f32, size: f32| if edge > 0.0 { edge.max(size) } else { 0.0 };
        let all = Edges {
            left: whole(edges.left, self.vertical),
            right: whole(edges.right, self.vertical),
            bottom: whole(edges.bottom, self.horizontal),
            top: 0.0,
        };
        let has_css = tree[self.id].css.is_some();
        let measured = (has_css && all != edges).then(|| {
            let style = Rc::clone(&tree[self.id].style);
            self.reserve(tree, all);
            std::mem::replace(&mut tree[self.id].style, style)
        });
        if measured.is_some() || tree[self.id].measured_style.is_some() {
            tree[self.id].measured_style = measured;
        }
        self.reserve(tree, edges);
    }

    fn reserve(&self, tree: &mut BoxTree<'_>, edges: Edges<f32>) {
        let row_flex_item = tree[self.id].parent.is_some_and(|parent| {
            matches!(
                tree[parent].style.flex_direction,
                taffy::FlexDirection::Row | taffy::FlexDirection::RowReverse
            )
        });
        let node = &mut tree.boxes[self.id];
        if node.gutter != edges {
            node.gutter = edges;
        }
        let style = Rc::make_mut(&mut node.style);
        let add = |border: LengthPercentage, gutter| {
            let ExpandedLengthPercentage::Length(px) = border.expand() else {
                unreachable!("CSS borders are absolute")
            };
            LengthPercentage::length(px + gutter)
        };
        style.border.left = add(self.border.left, edges.left);
        style.border.right = add(self.border.right, edges.right);
        style.border.bottom = add(self.border.bottom, edges.bottom);
        if self.box_sizing == BoxSizing::BorderBox {
            return;
        }
        let pos = node.css.as_ref().unwrap().get_position();
        let calcs = Rc::get_mut(&mut tree.calcs).expect("between layout passes");
        // Taffy takes `aspect-ratio` of the size without the scrollbars. If
        // there is nothing else around the content, that of the whole box is the
        // one it should take.
        let is_zero = |side: LengthPercentage| side == LengthPercentage::length(0.0);
        let bare = style.aspect_ratio.is_some()
            && [self.border, style.padding].iter().all(|sides| {
                [sides.left, sides.right, sides.top, sides.bottom]
                    .into_iter()
                    .all(is_zero)
            });
        style.box_sizing = if bare {
            BoxSizing::BorderBox
        } else {
            BoxSizing::ContentBox
        };
        let edges = if bare { Edges::default() } else { edges };
        let width = edges.left + edges.right;
        let height = edges.bottom;
        for (dimension, min_size, max_size, size, min, max, gutter) in [
            (
                &mut style.size.width,
                &mut style.min_size.width,
                &mut style.max_size.width,
                &pos.width,
                &pos.min_width,
                &pos.max_width,
                width,
            ),
            (
                &mut style.size.height,
                &mut style.min_size.height,
                &mut style.max_size.height,
                &pos.height,
                &pos.min_height,
                &pos.max_height,
                height,
            ),
        ] {
            // A table cell's specified dimensions are resolved by the table.
            if !dimension.is_auto()
                && let Some(value) = length_of_size(size)
            {
                *dimension = Dimension::from(calcs.inset_length(&value, gutter));
            }
            if !min_size.is_auto()
                && let Some(value) = length_of_size(min)
            {
                *min_size = calcs.inset_length(&value, gutter).into();
            }
            if !max_size.is_auto()
                && let Some(value) = length_of_max(max)
            {
                *max_size = calcs.inset_length(&value, gutter).into();
            }
        }
        if let FlexBasis::Size(CssSize::LengthPercentage(value)) = &pos.flex_basis {
            let gutter = if row_flex_item { width } else { height };
            style.flex_basis = calcs.inset_length(&value.0, gutter).into();
        }
    }
}

fn use_overflow(node: &mut BoxNode, axes: [Overflow; 2]) {
    node.used_overflow = Some(axes);
    let [x, y] = axes.map(crate::css::overflow);
    Rc::make_mut(&mut node.style).overflow = taffy::Point { x, y };
}

/// The box of the body, which is among the lines of the root element if it is out of
/// the flow beside text.
fn body_in(tree: &BoxTree<'_>, element: Id, document: &Document) -> Option<Id> {
    let is_body = |&id: &Id| {
        let node = &tree[id];
        !node.anonymous && document.html_element(node.owner) == Some("body")
    };
    let children = &tree[element].children;
    children.iter().copied().find(is_body).or_else(|| {
        let apart = children
            .iter()
            .filter(|&&child| tree[child].anonymous || tree[child].kind == FragmentKind::Line);
        apart
            .flat_map(|&child| &tree[child].children)
            .copied()
            .find(is_body)
    })
}

/// CSS Overflow propagates one element's overflow to the viewport. Keep
/// computed styles on both elements available for CSSOM and pseudo matching.
fn viewport_style(
    tree: &mut BoxTree<'_>,
    root: Id,
    document: &Document,
    cascade: &Cascade<'_>,
) -> Option<(crate::Css, NodeId)> {
    if tree[root].kind != FragmentKind::Viewport {
        return None;
    }
    let element = *tree[root].children.first()?;
    let css = tree[element].css.clone()?;
    let body = (document.html_element(tree[element].owner) == Some("html"))
        .then(|| body_in(tree, element, document))
        .flatten();
    let uncontained = |id: Id| {
        tree[id]
            .css
            .as_ref()
            .is_some_and(|css| crate::css::effective_contain(css).is_empty())
    };
    let source = body
        .filter(|&body| {
            uncontained(element)
                && uncontained(body)
                && *css.get_overflow_x() == Overflow::Visible
                && *css.get_overflow_y() == Overflow::Visible
        })
        .unwrap_or(element);
    let source_css = tree[source].css.as_ref()?;
    let axes =
        [*source_css.get_overflow_x(), *source_css.get_overflow_y()].map(|axis| match axis {
            Overflow::Visible => Overflow::Auto,
            Overflow::Clip => Overflow::Hidden,
            axis => axis,
        });
    let owner = viewport_part_owner(
        document,
        cascade,
        tree[element].owner,
        body.map(|id| tree[id].owner),
    );
    // The other one of the two can have been the source before.
    for id in [Some(element), body].into_iter().flatten() {
        let old = tree[id].style.overflow;
        if id == source {
            use_overflow(&mut tree[id], [Overflow::Visible; 2]);
        } else if let Some(css) = tree[id]
            .css
            .clone()
            .filter(|_| tree[id].used_overflow.is_some())
        {
            use_overflow(
                &mut tree[id],
                [*css.get_overflow_x(), *css.get_overflow_y()],
            );
            tree[id].used_overflow = None;
        }
        if tree[id].style.overflow != old {
            tree.boxes.invalidate(id);
            tree.boxes.mark_stale(id);
        }
    }
    use_overflow(&mut tree[root], axes);
    let direction = tree[element].style.direction;
    let style = Rc::make_mut(&mut tree[root].style);
    style.direction = direction;
    style.box_sizing = BoxSizing::BorderBox;
    Some((css, owner))
}

/// Lays out boxes that were built again in place of older ones. With `anew` none of
/// them is laid out as it was asked before.
fn relayout(tree: &mut BoxTree<'_>, rebuilt: &[Id], anew: bool) {
    let rebuilt: Vec<Id> = rebuilt
        .iter()
        .copied()
        .filter(|&id| tree.boxes.get(id).is_some())
        .collect();
    // Boxes further up also still list the old out-of-flow boxes in their
    // results until each rebuilt one was laid out.
    let lists_old_boxes = |&id: &Id| {
        let full = tree[id].cache.full.as_ref();
        full.is_some_and(|full| !full.output.oof_candidates.is_empty())
    };
    if anew || rebuilt.len() > 1 && rebuilt.iter().any(lists_old_boxes) {
        for &id in &rebuilt {
            tree[id].restyled = false;
            tree.boxes.invalidate(id);
        }
        return;
    }
    tree.absorb(&rebuilt);
    tree.settle();
}

/// Boxes by how deep they are in the tree, the deepest first.
fn inner_first(boxes: &Boxes, mut ids: Vec<Id>) -> Vec<Id> {
    if ids.len() < 2 {
        return ids;
    }
    // Those around others are known from the way up from these.
    let mut depths: FxHashMap<Id, usize> = ids.iter().map(|&id| (id, usize::MAX)).collect();
    let mut passed = Vec::new();
    for &id in &ids {
        let (mut next, mut steps) = (Some(id), 0);
        let above = loop {
            let Some(id) = next else {
                break 0;
            };
            match depths.get(&id) {
                Some(&usize::MAX) => passed.push((id, steps)),
                Some(&depth) => break depth,
                None => {}
            }
            steps += 1;
            next = boxes.layout_parent(id);
        };
        for (id, at) in passed.drain(..) {
            depths.insert(id, above + steps - at);
        }
    }
    ids.sort_unstable_by_key(|id| std::cmp::Reverse((depths[id], usize::from(*id))));
    ids
}

/// Whether one of `around` is around a box. `known` has the answers for boxes that
/// were asked about before.
fn is_inside(
    boxes: &Boxes,
    id: Id,
    around: &FxHashSet<Id>,
    known: &mut FxHashMap<Id, bool>,
) -> bool {
    let mut passed = vec![id];
    let mut next = boxes[id].parent;
    let inside = loop {
        let Some(id) = next else {
            break false;
        };
        if around.contains(&id) {
            break true;
        }
        if let Some(&inside) = known.get(&id) {
            break inside;
        }
        passed.push(id);
        next = boxes[id].parent;
    };
    known.extend(passed.into_iter().map(|id| (id, inside)));
    inside
}

/// Lays the tree out. `fresh` lists the boxes that are new since the last
/// layout, and `rebuilt` those of them that replaced one.
///
/// As in Chromium, a box starts with the scrollbars it had. One goes only
/// when the content fits beside it, so content that fits just because of the
/// room the scrollbar takes up leaves it there. With `keep` none goes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout(
    tree: &mut BoxTree<'_>,
    bars: &mut Bars,
    fresh: &[Id],
    rebuilt: &[Id],
    root: Id,
    document: &Document,
    cascade: &Cascade<'_>,
    viewport: Size,
    theme: Option<ScrollbarTheme>,
    full: bool,
    restyles_viewport: bool,
    carried: &Carried,
    keep: bool,
) {
    let lay_out = |tree: &mut BoxTree<'_>| {
        taffy::compute_root_layout(
            tree,
            root,
            taffy::Size {
                width: AvailableSpace::Definite(viewport.width),
                height: AvailableSpace::Definite(viewport.height),
            },
        );
        tree.settle();
    };
    let layout_root = |tree: &mut BoxTree<'_>| {
        lay_out(tree);
        tree.settle_anchors(lay_out);
        tree.follow_transforms(root);
    };
    let Some(theme) = theme else {
        relayout(tree, rebuilt, false);
        layout_root(tree);
        tree.mark_last_lines();
        return;
    };
    let viewport_style = (full || restyles_viewport)
        .then(|| viewport_style(tree, root, document, cascade))
        .flatten();
    // These can stay where their scrollbars change: the viewport, and the root
    // element and the body, one of which scrolls the viewport and the other one
    // itself.
    let mut kept_scrollers = Vec::new();
    if restyles_viewport && !full {
        let element = tree[root].children.first().copied();
        let body = element.and_then(|element| body_in(tree, element, document));
        let new: FxHashSet<Id> = fresh.iter().copied().collect();
        for id in [Some(root), element, body].into_iter().flatten() {
            if new.contains(&id) {
                continue;
            }
            let had = axes(tree[id].gutter);
            if let Some(bar) = bars.0.remove(&id) {
                bar.apply(tree, Edges::default());
            }
            if tree[id].scrollbars.is_some() {
                tree[id].scrollbars = None;
            }
            tree.boxes.invalidate(id);
            tree.boxes.mark_stale(id);
            kept_scrollers.push((id, had));
        }
    }
    for id in std::mem::take(&mut tree.bordered) {
        let Some(bar) = bars.0.get_mut(&id) else {
            continue;
        };
        bar.border = tree[id].style.border;
        let gutter = tree[id].gutter;
        if gutter != Edges::default() {
            bar.apply(tree, gutter);
        }
    }
    if !carried.reset.is_empty() {
        for bar in bars.0.values() {
            let node = &tree[bar.id];
            if axes(node.gutter) == [false; 2] || !carried.resets(document, node.owner) {
                continue;
            }
            let edges = bar.edges(tree, viewport, false, [false; 2]);
            if edges != tree[bar.id].gutter {
                bar.apply(tree, edges);
                tree.boxes.invalidate(bar.id);
            }
        }
    }
    for id in fresh
        .iter()
        .copied()
        .chain(kept_scrollers.iter().map(|&(id, _)| id))
    {
        let node = &mut tree[id];
        if let Content::Control(control) = &mut node.content {
            let css = node.css.as_ref().expect("styled control");
            if control.kind == crate::controls::Kind::Multiline {
                control.set_textarea_gutter(css, theme);
            }
        }
        let bar = Candidate::new(
            id,
            &tree[id],
            document,
            cascade,
            theme,
            viewport_style.as_ref().filter(|_| id == root),
        );
        let Some(bar) = bar else {
            bars.remove(id);
            continue;
        };
        let node = &tree[id];
        let kept = carried
            .gone
            .get(&(node.owner, node.kind as u8))
            .filter(|_| !carried.resets(document, node.owner));
        let had = kept_scrollers.iter().find(|&&(kept, _)| kept == id);
        let kept = had.map(|&(_, had)| had).or(kept.copied());
        let edges = bar.edges(tree, viewport, false, kept.unwrap_or_default());
        if edges != Edges::default() {
            bar.apply(tree, edges);
            // The box around it holds its borders, whatever size it answers.
            tree[id].restyled = true;
        }
        bars.0.insert(id, bar);
    }
    // The scrollbars that boxes got since the space around them last changed.
    // They keep those, or content that only overflows without one would never
    // settle.
    let mut grown: FxHashMap<Id, Axes> = FxHashMap::default();
    // Boxes whose scrollbars were made narrower since then, when the
    // containing block first supplied a percentage basis. A second time only
    // follows from the first: the box around shrinks with its scrollbars.
    let mut narrowed: FxHashSet<Id> = FxHashSet::default();
    // Boxes that start with scrollbars of the full width, as new ones do.
    let mut started: FxHashSet<Id> = fresh.iter().copied().collect();
    started.extend(kept_scrollers.iter().map(|&(id, _)| id));
    // Each candidate can lose and get a scrollbar on two axes, plus those two
    // steps. Nested ones start over with the box around them, which must not
    // keep the document thread in layout.
    let mut remaining = bars.0.len().saturating_mul(6);
    // The width of the page can be another one where the viewport scrolls in another way.
    relayout(tree, rebuilt, !kept_scrollers.is_empty());
    if !kept_scrollers.is_empty()
        && let Some(bar) = bars.0.get(&root)
        && bar.overflow[1] == Overflow::Auto
        && tree[root].gutter == Edges::default()
        && probe::is_longer(tree, root, viewport.height, layout_root)
    {
        let edges = bar.edges(tree, viewport, false, [false, true]);
        bar.apply(tree, edges);
        grown.insert(root, [false, true]);
    }
    let mut again = false;
    loop {
        if std::mem::replace(&mut again, true)
            && let Some(foresight) = &mut tree.foresight
        {
            foresight.restart();
        }
        layout_root(tree);
        if remaining == 0 {
            break;
        }
        remaining -= 1;
        // Settle inner scrollers before measuring ancestors. Those that were
        // not laid out again keep what they have.
        let laid_out = bars.0.values().filter(|bar| {
            let emission = &tree[bar.id].emission;
            let has_new = emission.touched && tree.counts.layouts_recomputed > 0;
            emission.stale || emission.reached || bar.loose && has_new
        });
        let laid_out = inner_first(&tree.boxes, laid_out.map(|bar| bar.id).collect());
        // The boxes that need another layout, and those of them that can get another
        // size or content from it.
        let mut dirty = FxHashSet::default();
        let mut unsettled = FxHashSet::default();
        let mut changed = FxHashSet::default();
        let mut held = held::Held::default();
        for id in laid_out {
            if unsettled.contains(&id) {
                continue;
            }
            let bar = &bars.0[&id];
            let current = tree[id].gutter;
            let had = axes(current);
            let full = bar.edges(tree, viewport, false, had);
            let edges = if started.insert(id) && full != current {
                full
            } else if keep {
                bar.edges(tree, viewport, true, had)
            } else if let Some(&kept) = grown.get(&id) {
                bar.edges(tree, viewport, true, kept)
            } else {
                // As in Chromium, a transform alone does not make both go.
                let measure = !tree[id].emission.stale || !bar.fits_without_both(tree);
                let edges = bar.edges(tree, viewport, measure, [false; 2]);
                let differs = axes(edges) == had.map(|had| !had);
                // One scrollbar in place of the other can be there only for
                // the one that goes, so measure without both.
                if differs && had != [false; 2] {
                    bar.edges(tree, viewport, false, [false; 2])
                } else {
                    edges
                }
            };
            let now = axes(edges);
            let new = [0, 1].map(|axis| now[axis] && !had[axis]);
            let narrows = now == had && edges != full;
            if current == edges || narrows && !narrowed.insert(id) {
                continue;
            }
            bar.apply(tree, edges);
            changed.insert(id);
            if new != [false; 2] {
                let kept = grown.entry(id).or_default();
                *kept = [0, 1].map(|axis| kept[axis] || new[axis]);
            }
            let mark = |boxes: &mut FxHashSet<Id>| {
                let around = std::iter::successors(Some(id), |&id| tree.boxes.layout_parent(id));
                for id in around {
                    if !boxes.insert(id) {
                        break;
                    }
                }
            };
            mark(&mut dirty);
            if tree.without_shortcuts || !held.keeps_answer(tree, id) {
                mark(&mut unsettled);
            }
        }
        // What is in a box whose scrollbars changed starts over with it.
        let mut inside = FxHashMap::default();
        grown.retain(|&id, _| !is_inside(&tree.boxes, id, &changed, &mut inside));
        narrowed.retain(|&id| !is_inside(&tree.boxes, id, &changed, &mut inside));
        if dirty.is_empty() {
            break;
        }
        for id in dirty {
            tree[id].cache.clear();
        }
    }
    tree.mark_last_lines();
    for bar in bars.0.values_mut() {
        let emission = &tree[bar.id].emission;
        if emission.stale {
            bar.loose = bar.is_loose(tree);
        }
        if !(emission.stale || emission.reached) {
            continue;
        }
        let style = appearance::resolve(bar, tree, document, cascade, theme);
        if tree[bar.id].scrollbars.as_deref() == style.as_ref() {
            continue;
        }
        tree[bar.id].scrollbars = style.map(std::sync::Arc::new);
        // Also without a layout, as after a transform changed what the box scrolls,
        // where a scrollbar takes up no room.
        tree.boxes.mark_stale(bar.id);
    }
}
