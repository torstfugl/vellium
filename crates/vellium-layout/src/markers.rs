// SPDX-License-Identifier: MIT
//! The markers of list items: what they show, how large they are and where they go, as in
//! Chromium's `ListMarker`.
use std::{collections::HashMap, rc::Rc};

use style::{
    computed_values::list_style_position::T as Position,
    counter_style::CounterStyle,
    selector_parser::PseudoElement,
    values::generics::counters::ContentItem,
    values::{computed::Image, generics::counters::Content as CssContent},
};
use taffy::{
    AvailableSpace, BlockContext, BoxSizing, Display, Layout, LayoutInput, LayoutOutput,
    LayoutPartialTree, LengthPercentage, LengthPercentageAuto, Line, MaybeResolve, Point, Rect,
    RequestedAxis, ResolveOrZero, RunMode, ScrollableOverflow, Size, SizingMode, Style,
};
use vellium_assets::IntrinsicSize;
use vellium_mirror::Document;
use vellium_types::{
    NodeId, Rect as Area,
    fragment::{BulletShape, FragmentKind, ListMarker},
};

use crate::{
    Css, Id,
    boxes::Builder,
    tree::{BoxNode, BoxTree, Content, Replacement},
};

/// Between the item and a bullet or an image, in pixels.
const PADDING: f32 = 8.0;

/// What the marker of a list item shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Label {
    Bullet(&'static str),
    Text {
        text: String,
        /// Whether it is another one after a change to the items before it.
        counts: bool,
    },
    /// The image is in the background of the marker.
    Image(IntrinsicSize),
}

impl Label {
    /// The text that accessibility has for it.
    pub fn text(&self) -> &str {
        match self {
            Self::Bullet(text) => text,
            Self::Text { text, .. } => text,
            Self::Image(_) => "",
        }
    }
}

/// The label of a list item without an image. `ordinal` gives the number of the item when
/// the label counts.
pub(crate) fn label(
    document: &Document,
    owner: NodeId,
    css: &Css,
    ordinal: impl FnOnce() -> Option<i32>,
) -> Option<Label> {
    let marker = document.pseudo_style(owner, PseudoElement::Marker);
    match marker.as_ref().map(|css| css.get_content()) {
        Some(CssContent::None) => return None,
        Some(CssContent::Items(content)) => {
            let items = &content.items[..content.alt_start];
            let counts = items.iter().any(counts_list_items);
            let ordinal = if counts { ordinal()? } else { 0 };
            let text = items
                .iter()
                .filter_map(|item| match item {
                    ContentItem::String(text) => Some(text.to_string()),
                    ContentItem::OpenQuote => Some("“".into()),
                    ContentItem::CloseQuote => Some("”".into()),
                    ContentItem::Counter(_, style) if counts_list_items(item) => {
                        Some(match style {
                            CounterStyle::None => String::new(),
                            CounterStyle::String(text) => text.to_string(),
                            _ => match bullet(style) {
                                Some(text) => text.into(),
                                None => document.counter_text(owner, style, ordinal, false),
                            },
                        })
                    }
                    _ => None,
                })
                .collect();
            return Some(Label::Text { text, counts });
        }
        _ => {}
    }
    let style = &css.get_list_style_type().0;
    let (text, counts) = match style {
        CounterStyle::None => return None,
        CounterStyle::String(text) => (text.to_string(), false),
        _ => match bullet(style) {
            Some(text) => return Some(Label::Bullet(text)),
            None => (document.counter_text(owner, style, ordinal()?, true), true),
        },
    };
    Some(Label::Text { text, counts })
}

/// The counter that numbers the items of lists is the only one there is.
fn counts_list_items<I>(item: &ContentItem<I>) -> bool {
    matches!(item, ContentItem::Counter(name, _) if name.0 == *"list-item")
}

/// The text for a counter style that shows the same bullet for each number.
fn bullet(style: &CounterStyle) -> Option<&'static str> {
    let CounterStyle::Name(name) = style else {
        return None;
    };
    Some(match name.0.as_str() {
        "disc" => "•",
        "circle" => "◦",
        "square" => "▪",
        "disclosure-open" => "▾",
        "disclosure-closed" => "▸",
        _ => return None,
    })
}

/// Whether the marker of an element without a box changes with the items before it.
pub(crate) fn counts_items(document: &Document, node: NodeId) -> bool {
    document.computed_style(node).is_some_and(|css| {
        css.get_display().is_list_item()
            && (numbers(&css) || {
                let marker = document.pseudo_style(node, PseudoElement::Marker);
                marker.is_some_and(|css| match css.get_content() {
                    CssContent::Items(content) => content.items.iter().any(counts_list_items),
                    _ => false,
                })
            })
    })
}

/// The same for a box.
pub(crate) fn has_number(node: &BoxNode) -> bool {
    (node.css.as_ref()).is_some_and(|css| css.get_display().is_list_item() && numbers(css))
        || matches!(node.label, Some(Label::Text { counts: true, .. }))
}

fn numbers(css: &Css) -> bool {
    let style = &css.get_list_style_type().0;
    !matches!(style, CounterStyle::None | CounterStyle::String(_)) && bullet(style).is_none()
}

/// The number of every item in a list, counted in one pass.
pub(crate) fn ordinals(document: &Document, list: NodeId) -> HashMap<NodeId, i32> {
    let number = |node, name| {
        document
            .attribute_str(node, name)
            .and_then(|value| value.parse::<i32>().ok())
    };
    let mut next = number(list, "start").unwrap_or(1);
    let mut ordinals = HashMap::new();
    for &child in document.children(list).unwrap_or_default() {
        if document.html_element(child) != Some("li") {
            ordinals.insert(child, next);
            continue;
        }
        let ordinal = number(child, "value").unwrap_or(next);
        ordinals.insert(child, ordinal);
        next = ordinal.saturating_add(1);
    }
    ordinals
}

/// The size of a triangle.
fn triangle_size(font_size: f32) -> f32 {
    in_units(font_size * 0.66)
}

/// Chromium has lengths in multiples of 1/64 pixels.
fn in_units(length: f32) -> f32 {
    (length * 64.0).floor() / 64.0
}

impl Builder<'_, '_> {
    pub fn marker_label(&mut self, owner: NodeId, css: &Css) -> Option<Label> {
        let image = &css.get_list().list_style_image;
        if !matches!(image, Image::None)
            && let Some(size) = self.image_size(image)
            && !(self.document.pseudo_style(owner, PseudoElement::Marker))
                .is_some_and(|css| !matches!(css.get_content(), CssContent::Normal))
        {
            return Some(Label::Image(size));
        }
        let document = self.document;
        label(document, owner, css, || {
            let parent = document.parent(owner)?;
            self.ordinals
                .entry(parent)
                .or_insert_with(|| ordinals(document, parent))
                .get(&owner)
                .copied()
        })
    }

    /// The natural size of an image, or nothing if there is none.
    fn image_size(&mut self, image: &Image) -> Option<IntrinsicSize> {
        match image {
            Image::Url(url) => {
                let image = self.images.find(self.resources(), url.url()?)?;
                Some(image.intrinsic)
            }
            Image::Gradient(_) => Some(IntrinsicSize {
                width: None,
                height: None,
                ratio: None,
            }),
            Image::ImageSet(set) => self.image_size(&set.items.get(set.selected_index)?.image),
            _ => None,
        }
    }

    /// The box of a marker, and whether it is outside of the lines.
    pub fn marker(&mut self, owner: NodeId, item: &Css, label: &Label) -> Option<(Id, bool)> {
        let css = self.cascade.marker_style(self.document, owner)?;
        let outside = *item.get_list_style_position() == Position::Outside
            // The first child of that is its legend.
            && self.document.html_element(owner) != Some("fieldset");
        let rtl = *css.get_direction() == style::computed_values::direction::T::Rtl;
        let font_size = css.get_font().font_size.used_size().px();
        // How far the marker is from the edges of its box, and an outside one from the item.
        let mut margins = [0.0; 2];
        let mut before = 0.0;
        // Over and under it.
        let mut padding = [0.0; 2];
        // The pointer finds text on a line, and also the box of a marker beside it.
        let shown = |bullet, text: Area, height: f32| {
            let top = if outside {
                text.origin.y.min(0.0)
            } else {
                text.origin.y
            };
            let bottom = if outside {
                text.max_y().max(height)
            } else {
                text.max_y()
            };
            ListMarker {
                bullet,
                area: Area::new(0.0, top, text.size.width, bottom - top),
            }
        };
        let marker = match label {
            Label::Text { text, .. } if text.is_empty() && !outside => return None,
            Label::Text { text, .. } => {
                // A space at the end of a line has no width there.
                let is_alone = !outside
                    && self.document.children(owner).is_none_or(<[_]>::is_empty)
                    && [PseudoElement::Before, PseudoElement::After]
                        .iter()
                        .all(|&pseudo| self.document.pseudo_style(owner, pseudo).is_none());
                let text = if is_alone {
                    text.trim_end_matches(' ')
                } else {
                    text
                };
                // Its other spaces keep their width.
                let text = Self::generated_text(owner, &css, &text.replace(' ', "\u{a0}"));
                self.generated_box(owner, FragmentKind::Marker, &css, text)
            }
            Label::Image(natural) => {
                let strut = self.tree.strut(&css);
                let ([ascent, descent], [over, under]) = (strut.extent, strut.line);
                let (square, under) = (ascent / 2.0, under.max(0.0));
                let size = match (natural.width, natural.height, natural.ratio) {
                    (None, None, None) => [square; 2],
                    (None, None, Some(ratio)) => {
                        [(square * ratio).min(square), (square / ratio).min(square)]
                    }
                    _ => natural.default_object_size(),
                };
                margins[1] = PADDING - 1.0;
                before = PADDING - 1.0;
                // It stands on the line that text would have.
                let above = (over - size[1]).max(0.0);
                padding = [above, under];
                let baseline = above + size[1];
                // Beside the item the pointer finds the box alone.
                let text = match outside {
                    true => Area::new(0.0, 0.0, size[0], baseline + under),
                    false => Area::new(0.0, baseline - ascent, size[0], ascent + descent),
                };
                let art = Replacement::Marker(shown(None, text, baseline + under), baseline);
                let size = IntrinsicSize::dimensions(size[0], size[1]);
                self.marker_atom(owner, css, size, art)
            }
            Label::Bullet(text) => {
                let strut = self.tree.strut(&css);
                let ([ascent, descent], [over, under]) = (strut.extent, strut.line);
                let shape = match *text {
                    "◦" => BulletShape::Circle,
                    "▪" => BulletShape::Square,
                    "▾" => BulletShape::Down,
                    "▸" if rtl => BulletShape::Left,
                    "▸" => BulletShape::Right,
                    _ => BulletShape::Disc,
                };
                // The top of the letters, from which the bullet goes down.
                let top = over - ascent;
                let (width, rect) = if matches!(
                    shape,
                    BulletShape::Down | BulletShape::Left | BulletShape::Right
                ) {
                    let size = triangle_size(font_size);
                    margins[1] = in_units(font_size * 0.4);
                    before = PADDING;
                    (size, Area::new(0.0, top + ascent - size, size, size))
                } else {
                    let ascent = ascent as i32;
                    let around = ascent * 2 / 3;
                    let size = (around + 1) / 2;
                    let width = if font_size > 0.0 { size + 2 } else { 0 };
                    margins = [-1.0, font_size];
                    before = (around - width) as f32 + PADDING;
                    let y = 3 * (ascent - around) / 2;
                    let rect = Area::new(1.0, top + y as f32, size as f32, size as f32);
                    (width as f32, rect)
                };
                let size = IntrinsicSize::dimensions(width, over + under);
                let text = Area::new(0.0, top, width, ascent + descent);
                let art = shown(Some((shape, rect)), text, over + under);
                let art = Replacement::Marker(art, over);
                self.marker_atom(owner, css, size, art)
            }
        };
        // Its size comes from what is in it, independently of the list item's box.
        let mut style = Style {
            display: Display::Block,
            ..Default::default()
        };
        [style.padding.top, style.padding.bottom] = padding.map(LengthPercentage::length);
        if outside {
            style.margin.right = LengthPercentageAuto::length(before);
        } else {
            let [start, end] = margins.map(LengthPercentageAuto::length);
            [style.margin.left, style.margin.right] = if rtl { [end, start] } else { [start, end] };
        }
        let node = &mut self.tree[marker];
        node.style = Rc::new(style);
        node.claims = taffy::ContainingBlockClaims::NONE;
        Some((marker, outside))
    }

    fn marker_atom(
        &mut self,
        owner: NodeId,
        css: Css,
        size: IntrinsicSize,
        content: Replacement,
    ) -> Id {
        self.tree.add(
            owner,
            FragmentKind::Marker,
            Some(css),
            Style::default(),
            Content::Replaced(Box::new((size, content))),
        )
    }
}

impl BoxTree<'_> {
    /// Lays out a list item, then its marker beside what has the first baseline in it.
    /// That goes down for a marker that reaches higher.
    pub fn compute_marked(
        &mut self,
        id: Id,
        mut input: LayoutInput,
        mut block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        // As in Chromium the marker counts beside blocks, though not beside text.
        if input.known_dimensions.width.is_none()
            && self[id].style.size.width.is_auto()
            && !self.is_lines(id)
        {
            let question = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                ..input
            };
            let marker = self.measure_marker(id).size.width;
            let node = &self[id].style;
            let resolve = |handle, basis| self.calcs.resolve(handle, basis);
            let basis = input.parent_size.width;
            let edges = node.padding.resolve_or_zero(basis, resolve)
                + node.border.resolve_or_zero(basis, resolve);
            let outside = match node.box_sizing {
                BoxSizing::BorderBox => 0.0,
                BoxSizing::ContentBox => edges.horizontal_axis_sum(),
            };
            let max: Option<f32> = node.max_size.width.maybe_resolve(basis, resolve);
            let max = max.map_or(f32::INFINITY, |max| max + outside);
            let least = (marker + edges.horizontal_axis_sum()).min(max);
            let mut output = self.compute_box(id, question, block.as_deref_mut());
            let is_wider = output.size.width < least;
            output.size.width = output.size.width.max(least);
            if input.run_mode == RunMode::ComputeSize && input.axis == RequestedAxis::Horizontal {
                return output;
            }
            if is_wider {
                input.known_dimensions.width = Some(least);
            }
        }
        if input.run_mode == RunMode::ComputeSize {
            if input.axis == RequestedAxis::Horizontal {
                return self.compute_box(id, input, block);
            }
            // The height goes by the baselines, which only a full layout has.
            let full = LayoutInput {
                run_mode: RunMode::PerformLayout,
                axis: RequestedAxis::Both,
                ..input
            };
            return self.compute(id, full, block);
        }
        let calcs = Rc::clone(&self.calcs);
        let resolve = |handle, basis| calcs.resolve(handle, basis);
        let style = Rc::clone(&self[id].style);
        let basis = input.parent_size.width;
        let padding = style.padding.resolve_or_zero(basis, resolve);
        let border = style.border.resolve_or_zero(basis, resolve);
        let edges = padding + border;
        let rtl = style.direction.is_rtl();
        // Floats that come from around the item move the marker as well.
        let mut beside = 0.0;
        if let (Some(block), Some(width)) = (&mut block, input.known_dimensions.width)
            && block.has_active_floats(0.0)
            && !matches!(style.display, Display::FlowRoot)
        {
            block.set_width(width);
            block.apply_content_box_inset(taffy::FloatInsets::new(edges.left, edges.right));
            let slot = block.find_line_slot(edges.top, 0.0);
            beside = match rtl {
                false => slot.x - edges.left,
                true => width - edges.right - slot.x - slot.width,
            };
        }
        let output = self.compute_box(id, input, block);
        let marker = self[id].children[0];
        self[marker].layout.location.x += if rtl { -beside } else { beside };
        output
    }

    /// Places the marker of a list item that has its other contents, before what goes by
    /// where those are.
    pub fn place_marker(&mut self, id: Id, input: &LayoutInput, output: &mut LayoutOutput) {
        let marker = self[id].children[0];
        let own = self.measure_marker(id);
        let calcs = Rc::clone(&self.calcs);
        let resolve = |handle, basis| calcs.resolve(handle, basis);
        let style = Rc::clone(&self[id].style);
        let basis = input.parent_size.width;
        let border = style.border.resolve_or_zero(basis, resolve);
        let edges = style.padding.resolve_or_zero(basis, resolve) + border;
        let over = own.baselines.first.unwrap_or(own.size.height);
        let own_height: Option<f32> = style
            .size
            .height
            .maybe_resolve(input.parent_size.height, resolve);
        let open = input.known_dimensions.height.is_none() && own_height.is_none();
        let first = output.baselines.first.and_then(|_| {
            let children = self.layout_children(id).iter();
            children.copied().position(|child| {
                let node = &self[child];
                node.baselines.first.is_some()
                    && !node.style.position.is_out_of_flow()
                    && !node.style.float.is_floated()
            })
        });
        let mut top = edges.top;
        if let (Some(baseline), Some(index)) = (output.baselines.first, first) {
            top = baseline - over;
            let children = self.layout_children(id)[index..].to_vec();
            let down = self[children[0]].layout.location.y - top;
            if down > 0.0 {
                top += down;
                for child in children {
                    if self[child].style.position.is_out_of_flow() {
                        continue;
                    }
                    self[child].layout.location.y += down;
                    self.anchors.note_moved(child);
                }
                let mut overflow = output.scrollable_overflow_rect.rect();
                overflow.bottom += down;
                let reversed = output.scrollable_overflow_rect.is_reversed();
                output.scrollable_overflow_rect = ScrollableOverflow::new(overflow, reversed);
                output.oof_candidates.translate(Point { x: 0.0, y: down });
                output.baselines.first = Some(baseline + down);
                if open {
                    self.grow_item(id, input, output, down);
                }
            }
        } else {
            // As in Chromium an item with nothing in it has a line all the same. One with
            // blocks is as high as its marker, which starts at the edge of its border then.
            let css = self[id].css.clone().filter(|_| self.is_lines(id));
            let baseline = css.map(|css| {
                let [above, below] = self.strut(&css).line;
                let baseline = above.max(over);
                top += baseline - over;
                if open {
                    let height = baseline + below + edges.vertical_axis_sum();
                    self.grow_item(id, input, output, (height - output.size.height).max(0.0));
                }
                edges.top + baseline
            });
            if baseline.is_none() {
                top = 0.0;
                if output.size.height < own.size.height {
                    output.size.height = own.size.height;
                    output.margins_can_collapse_through = false;
                }
            }
            if !style.contain.suppresses_baseline() {
                output.baselines.first = baseline;
                output.baselines.last = baseline;
            }
        }
        let node = &self[marker];
        let margin = node.style.margin.resolve_or_zero(None, resolve);
        let left = match style.direction.is_rtl() {
            false => -own.size.width - margin.right,
            true => output.size.width + margin.right,
        };
        let layout = Layout {
            size: own.size,
            location: Point { x: left, y: top },
            padding: node.style.padding.resolve_or_zero(None, resolve),
            margin,
            scrollable_overflow_rect: own.scrollable_overflow_rect,
            ..Layout::new()
        };
        self.set_unrounded_layout(marker, &layout);
        if crate::reach::scrolls(&style) {
            // It is before the start of what the item scrolls.
            return;
        }
        // As in Chromium it can make what is around the item scroll.
        let node = &self[marker];
        let area = crate::stacks::contribution(node, node.layout.scrollable_overflow_rect.rect());
        let at = Point {
            x: left - border.left,
            y: top - border.top,
        };
        let area = Rect {
            left: area.left + at.x,
            right: area.right + at.x,
            top: area.top + at.y,
            bottom: area.bottom + at.y,
        };
        let overflow = output.scrollable_overflow_rect;
        output.scrollable_overflow_rect =
            ScrollableOverflow::new(overflow.rect().union(area), overflow.is_reversed());
    }

    fn measure_marker(&mut self, id: Id) -> LayoutOutput {
        // Its lines do not count for a clamp around the item.
        let clamp = self.clamp.take();
        let marker = self[id].children[0];
        let output = self.compute_child_layout(marker, question_of_marker());
        self.clamp = clamp;
        output
    }

    /// Whether a list item has no blocks in its flow.
    fn is_lines(&self, id: Id) -> bool {
        self.layout_children(id).iter().all(|&child| {
            let node = &self[child];
            node.style.position.is_out_of_flow()
                || node.style.float.is_floated()
                || matches!(node.content, Content::Inline(_))
        })
    }

    /// Makes a list item higher for its marker.
    fn grow_item(&self, id: Id, input: &LayoutInput, output: &mut LayoutOutput, more: f32) {
        if more == 0.0 {
            return;
        }
        let style = &self[id].style;
        let resolve = |handle, basis| self.calcs.resolve(handle, basis);
        let outside = match style.box_sizing {
            BoxSizing::BorderBox => 0.0,
            BoxSizing::ContentBox => {
                let basis = input.parent_size.width;
                let padding = style.padding.resolve_or_zero(basis, resolve);
                (padding + style.border.resolve_or_zero(basis, resolve)).vertical_axis_sum()
            }
        };
        let basis = input.parent_size.height;
        let max: Option<f32> = style.max_size.height.maybe_resolve(basis, resolve);
        let max = max.map_or(f32::INFINITY, |max| max + outside);
        output.size.height = (output.size.height + more).min(max).max(output.size.height);
        output.margins_can_collapse_through = false;
    }
}

fn question_of_marker() -> LayoutInput {
    LayoutInput {
        run_mode: RunMode::PerformLayout,
        sizing_mode: SizingMode::InherentSize,
        axis: RequestedAxis::Both,
        known_dimensions: Size::NONE,
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size::NONE,
        available_space: Size {
            width: AvailableSpace::MaxContent,
            height: AvailableSpace::MaxContent,
        },
        vertical_margins_are_collapsible: Line::FALSE,
    }
}
