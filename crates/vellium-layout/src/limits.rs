// SPDX-License-Identifier: MIT
//! Minimum and maximum sizes by content, `min-content`, `max-content` and
//! `fit-content`, and by the container, `stretch`. Taffy takes lengths there.
//!
//! Before a box lays out or measures its children, those with such a limit of
//! their width are measured, and their style gets the length. The widths are kept
//! with the answers of the box, so that content which stays is not measured again.
//! Content that changes always has the box around such a one lay out again.
//! `stretch` is a length by the size of the container, so nothing is measured.
//! A width that comes from `aspect-ratio` has the width of its content as a minimum.
//!
//! The height of the content depends on the width and on the height that the box
//! would have without those limits. So the box holds that height between them
//! itself when it is laid out, and Taffy asks it where it needs the result first.
use std::rc::Rc;

use taffy::{
    AvailableSpace, BlockContext, BoxSizing, Dimension, Display, FlexDirection, LayoutInput,
    LengthPercentageAuto, Line, MaybeResolve, MinMax, RequestedAxis, ResolveOrZero, RunMode, Size,
    SizingMode,
    prelude::TaffyAuto,
    style::{
        AlignContentKeyword, ExpandedDimension, ExpandedLengthPercentage,
        ExpandedLengthPercentageAuto,
    },
};

use crate::{
    Id,
    css::stylo::{
        ComputedValues, DisplayInside, MaxSize, Overflow, PreferredRatio, Size as CssSize,
    },
    tree::{BoxNode, BoxTree, Content},
};

/// A width that comes from content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keyword {
    Min,
    Max,
    Fit,
}

/// The limits of a box that come from its content or its container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    width: MinMax<Option<Keyword>, Option<Keyword>>,
    /// Whether they are the height of the content. All keywords are alike there.
    pub height: MinMax<bool, bool>,
    /// Whether the width comes from the height by `aspect-ratio`. It is not less than
    /// `min-content` then, unless the box scrolls.
    grows_from_ratio: bool,
    /// Which of them are the space in the container.
    pub stretches: MinMax<Size<bool>, Size<bool>>,
}

pub(crate) const NO_LIMITS: MinMax<bool, bool> = MinMax {
    min: false,
    max: false,
};

pub(crate) const NO_STRETCH: MinMax<Size<bool>, Size<bool>> = MinMax {
    min: Size {
        width: false,
        height: false,
    },
    max: Size {
        width: false,
        height: false,
    },
};

impl Limits {
    pub fn of(css: &ComputedValues, content: &Content) -> Option<Self> {
        let position = css.get_position();
        let min = |size: &CssSize| match size {
            CssSize::MinContent => Some(Keyword::Min),
            CssSize::MaxContent => Some(Keyword::Max),
            CssSize::FitContent => Some(Keyword::Fit),
            _ => None,
        };
        let max = |size: &MaxSize| match size {
            MaxSize::MinContent => Some(Keyword::Min),
            MaxSize::MaxContent => Some(Keyword::Max),
            MaxSize::FitContent => Some(Keyword::Fit),
            _ => None,
        };
        let stretches_min =
            |size: &CssSize| matches!(size, CssSize::Stretch | CssSize::WebkitFillAvailable);
        let stretches_max =
            |size: &MaxSize| matches!(size, MaxSize::Stretch | MaxSize::WebkitFillAvailable);
        // A table is as high as its content at least, and has no maximum.
        let is_table = css.get_display().inside() == DisplayInside::Table;
        let has_ratio = matches!(position.aspect_ratio.ratio, PreferredRatio::Ratio(_));
        let limits = Self {
            grows_from_ratio: has_ratio
                && matches!(content, Content::Container)
                && matches!(position.width, CssSize::Auto)
                && matches!(position.min_width, CssSize::Auto)
                && !matches!(position.height, CssSize::Auto)
                && matches!(css.get_overflow_x(), Overflow::Visible | Overflow::Clip),
            width: MinMax {
                min: min(&position.min_width),
                max: max(&position.max_width),
            },
            height: MinMax {
                min: !is_table && min(&position.min_height).is_some(),
                max: !is_table && max(&position.max_height).is_some(),
            },
            stretches: MinMax {
                min: Size {
                    width: stretches_min(&position.min_width),
                    height: stretches_min(&position.min_height),
                },
                max: Size {
                    width: stretches_max(&position.max_width),
                    height: stretches_max(&position.max_height),
                },
            },
        };
        let sized = matches!(
            content,
            Content::Container
                | Content::Table(_)
                | Content::Captioned
                | Content::Replaced(_)
                | Content::Control(_)
        );
        let some =
            limits.takes_width_of_content() || limits.height != NO_LIMITS || limits.stretches();
        (sized && some).then_some(limits)
    }
}

impl Limits {
    fn takes_width_of_content(self) -> bool {
        self.width.min.is_some() || self.width.max.is_some() || self.grows_from_ratio
    }

    fn stretches(self) -> bool {
        self.stretches != NO_STRETCH
    }

    /// Whether one of them is the height of the container.
    pub fn stretch_height(self) -> bool {
        self.stretches.min.height || self.stretches.max.height
    }
}

impl BoxNode {
    /// Which of its limits do not count for the height of its content. A minimum
    /// by content is larger than any maximum.
    pub(crate) fn without_height_limits(&self) -> MinMax<bool, bool> {
        let Some(limits) = self.limits else {
            return NO_LIMITS;
        };
        let measured = self.measures_content;
        MinMax {
            min: measured,
            max: measured || limits.height.min,
        }
    }

    /// The style of an image or a control, without the limits that do not count for
    /// its height.
    pub(crate) fn style_of_atom(&self) -> Rc<taffy::Style<style::Atom>> {
        let mut style = Rc::clone(&self.style);
        let without = self.without_height_limits();
        if without != NO_LIMITS {
            let style = Rc::make_mut(&mut style);
            if without.min {
                style.min_size.height = LengthPercentageAuto::AUTO;
            }
            if without.max {
                style.max_size.height = LengthPercentageAuto::AUTO;
            }
        }
        style
    }
}

impl BoxTree<'_> {
    /// Gives the children of a box the lengths of their limits.
    pub fn resolve_limits(&mut self, id: Id, input: &LayoutInput) {
        // As in Chromium, keywords are no limits for a cell.
        if !self.boxes.has_limits || self[id].content.holds_cells() {
            return;
        }
        let mut around = None;
        // The items of those have an automatic minimum by other rules.
        let has_items = matches!(self[id].content, Content::Container)
            && matches!(self[id].style.display, Display::Flex | Display::Grid);
        let known = input.known_dimensions.width.is_some();
        let measured = (!known).then_some(input.available_space.width);
        // The segments of a stack each do that for the children they lay out.
        let stack = self[id].stack.as_ref().map(|stack| stack.top.clone());
        for index in 0..stack.as_ref().unwrap_or(&self[id].children).len() {
            let child = stack.as_ref().unwrap_or(&self[id].children)[index];
            // The grid measures the boxes in its subgrids before those do.
            if self[child].style.subgrid.is_some() {
                self.resolve_limits(child, input);
            }
            let Some(limits) = self[child].limits else {
                continue;
            };
            if limits.takes_width_of_content() {
                self.resolve_widths_of(child, limits, has_items, measured);
            }
            // Taffy knows what an out-of-flow box has around it.
            if limits.stretches() && !self[child].style.position.is_out_of_flow() {
                let around = *around.get_or_insert_with(|| self.around(id, input));
                self.resolve_stretch_of(child, limits, around);
            }
        }
    }

    fn resolve_widths_of(
        &mut self,
        id: Id,
        limits: Limits,
        is_item: bool,
        measured: Option<AvailableSpace>,
    ) {
        let style = &self[id].style;
        // Percentages count for nothing in what content asks for.
        let length = |value: taffy::LengthPercentage| match value.expand() {
            ExpandedLengthPercentage::Length(px) => px,
            _ => 0.0,
        };
        let edges = match style.box_sizing {
            BoxSizing::BorderBox => 0.0,
            BoxSizing::ContentBox => [
                style.padding.left,
                style.padding.right,
                style.border.left,
                style.border.right,
            ]
            .map(length)
            .iter()
            .sum(),
        };
        let margins = [style.margin.left, style.margin.right]
            .map(|margin| match margin.expand() {
                ExpandedLengthPercentageAuto::Length(px) => px,
                _ => 0.0,
            })
            .iter()
            .sum::<f32>();
        // With a height of its own, a box with a ratio has its width by content from that.
        let by_ratio = style.aspect_ratio.and_then(|ratio| {
            let px = |size: LengthPercentageAuto| match size.expand() {
                ExpandedLengthPercentageAuto::Length(px) => Some(px),
                _ => None,
            };
            let ExpandedDimension::Length(height) = style.size.height.expand() else {
                return None;
            };
            let height = px(style.max_size.height).map_or(height, |max| height.min(max));
            let height = px(style.min_size.height).map_or(height, |min| height.max(min));
            Some(height * ratio)
        });
        // The content is measured without what the box itself says of its width.
        let own = (style.size.width, style.min_size.width, style.max_size.width);
        self.set_widths(
            id,
            (
                Dimension::AUTO,
                LengthPercentageAuto::AUTO,
                LengthPercentageAuto::AUTO,
            ),
        );
        // Those answers are not for the parent, which asks about the box as it is.
        let kept = std::mem::take(&mut self[id].cache);
        // Neither do they go by the tracks that a subgrid had until now.
        let subgrid = std::mem::take(&mut self[id].subgrid);
        let found = kept.found.as_ref();
        let mut widths = found.and_then(|found| found.content).unwrap_or_default();
        let mut width = |tree: &mut Self, space: AvailableSpace| {
            let slot = &mut widths[usize::from(space == AvailableSpace::MaxContent)];
            *slot.get_or_insert_with(|| (tree.content_width(id, space) - edges).max(0.0))
        };
        let least = (limits.grows_from_ratio && !is_item).then(|| {
            self[id].without_ratio = true;
            let least = width(self, AvailableSpace::MinContent);
            self[id].without_ratio = false;
            least
        });
        let mut width =
            |tree: &mut Self, space: AvailableSpace| by_ratio.unwrap_or_else(|| width(tree, space));
        let mut limit = |tree: &mut Self, keyword: Keyword| match keyword {
            Keyword::Min => LengthPercentageAuto::length(width(tree, AvailableSpace::MinContent)),
            Keyword::Max => LengthPercentageAuto::length(width(tree, AvailableSpace::MaxContent)),
            Keyword::Fit => {
                let least = width(tree, AvailableSpace::MinContent);
                let most = width(tree, AvailableSpace::MaxContent);
                // There is no width to go by yet while the container is measured.
                match measured {
                    Some(AvailableSpace::MinContent) => return LengthPercentageAuto::length(least),
                    Some(AvailableSpace::MaxContent) => return LengthPercentageAuto::length(most),
                    _ => {}
                }
                Rc::make_mut(&mut tree.calcs)
                    .fit(edges + margins, [least, most])
                    .into()
            }
        };
        // One by a ratio stays from a layout in a parent that had no items.
        let given = if limits.grows_from_ratio {
            LengthPercentageAuto::AUTO
        } else {
            own.1
        };
        let min = limits.width.min.map_or(given, |min| limit(self, min));
        let max = limits.width.max.map_or(own.2, |max| match max {
            // A box is no wider than the space it has unless it says so.
            Keyword::Fit if own.0.is_auto() || measured.is_some() => limit(self, Keyword::Max),
            max => limit(self, max),
        });
        let min = least.map_or(min, |least| {
            LengthPercentageAuto::length(match max.expand() {
                ExpandedLengthPercentageAuto::Length(max) => least.min(max),
                _ => least,
            })
        });
        let new = (own.0, min, max);
        self.set_widths(id, new);
        self[id].subgrid = subgrid;
        let cache = &mut self[id].cache;
        *cache = if new == own { kept } else { Default::default() };
        cache.found.get_or_insert_default().content = Some(widths);
    }

    fn set_widths(
        &mut self,
        id: Id,
        (size, min, max): (Dimension, LengthPercentageAuto, LengthPercentageAuto),
    ) {
        let style = Rc::make_mut(&mut self[id].style);
        style.size.width = size;
        style.min_size.width = min;
        style.max_size.width = max;
    }

    fn content_width(&mut self, id: Id, space: AvailableSpace) -> f32 {
        let input = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::ContentSize,
            axis: RequestedAxis::Horizontal,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width: space,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        };
        self.compute(id, input, None).size.width
    }

    /// What a box is around the children that stretch in it.
    fn around(&self, id: Id, input: &LayoutInput) -> Around {
        let node = match self[id].parent {
            Some(parent) if self.is_segment(id) => &self[parent],
            _ => &self[id],
        };
        let style = &node.style;
        let resolve = |handle, basis| self.calcs.resolve(handle, basis);
        let sides = |edges: taffy::Rect<taffy::LengthPercentage>| {
            edges.resolve_or_zero(input.parent_size.width, resolve)
        };
        let (padding, border) = (sides(style.padding), sides(style.border));
        let edges = padding + border;
        let is_segment = !std::ptr::eq(node, &self[id]);
        let width = input.known_dimensions.width.map(|width| {
            let inside = if is_segment {
                0.0
            } else {
                edges.left + edges.right
            };
            width - inside
        });
        // A margin that goes out of the container takes no room in it.
        let lets_out = matches!(node.content, Content::Container)
            && style.display == Display::Block
            && !style.overflow.x.is_scroll_container()
            && !style.overflow.y.is_scroll_container()
            && style.align_content.keyword == AlignContentKeyword::Normal
            && !style.contain.establishes_independent_formatting_context()
            && !style.position.is_out_of_flow();
        let collapsible = input.vertical_margins_are_collapsible;
        Around {
            width,
            lets_out: Line {
                start: lets_out && collapsible.start && edges.top == 0.0,
                end: lets_out && collapsible.end && edges.bottom == 0.0,
            },
        }
    }

    /// Gives a box on a line the size that `stretch` has there. Text that is as wide as
    /// its content is `open` and has no width for it yet.
    pub(crate) fn stretch_in_line(
        &self,
        style: &taffy::Style<style::Atom>,
        margin: taffy::Rect<f32>,
        open: bool,
        input: &mut LayoutInput,
    ) {
        let stretches = Size {
            width: style.size.width.is_stretch() && !open,
            height: style.size.height.is_stretch(),
        };
        if !stretches.width && !stretches.height {
            return;
        }
        let around = input.parent_size;
        let resolve = |handle, basis| self.calcs.resolve(handle, basis);
        let edges = match style.box_sizing {
            BoxSizing::BorderBox => Size::ZERO,
            BoxSizing::ContentBox => (style.padding.resolve_or_zero(around.width, resolve)
                + style.border.resolve_or_zero(around.width, resolve))
            .sum_axes(),
        };
        let limit = |size: Size<LengthPercentageAuto>| {
            let limits = size.maybe_resolve(around, resolve);
            limits.zip_map(edges, |limit, edges| limit.map(|limit: f32| limit + edges))
        };
        let space = Size {
            width: input.available_space.width.into_option(),
            height: (around.height).map(|height| (height - margin.top - margin.bottom).max(0.0)),
        };
        let space = space.zip_map(stretches, |space, stretches| space.filter(|_| stretches));
        let [min, max] = [limit(style.min_size), limit(style.max_size)];
        input.known_dimensions = space
            .zip_map(max, |size, max| {
                size.map(|size| max.map_or(size, |max: f32| size.min(max)))
            })
            .zip_map(min, |size, min| {
                size.map(|size| min.map_or(size, |min: f32| size.max(min)))
            });
    }

    /// `stretch` as a limit: the space in the container, less what the box has
    /// around it.
    fn resolve_stretch_of(&mut self, id: Id, limits: Limits, around: Around) {
        let style = Rc::clone(&self[id].style);
        let calcs = Rc::clone(&self.calcs);
        let resolve = |handle, basis| calcs.resolve(handle, basis);
        let margin = style.margin.resolve_or_zero(around.width, resolve);
        let edges = match style.box_sizing {
            BoxSizing::BorderBox => taffy::Rect::ZERO,
            BoxSizing::ContentBox => {
                style.padding.resolve_or_zero(around.width, resolve)
                    + style.border.resolve_or_zero(around.width, resolve)
            }
        };
        let lets_out = Line {
            start: around.lets_out.start && !style.float.is_floated(),
            end: around.lets_out.end && !style.float.is_floated(),
        };
        let top = if lets_out.start { 0.0 } else { margin.top };
        let bottom = if lets_out.end { 0.0 } else { margin.bottom };
        let calcs = Rc::make_mut(&mut self.calcs);
        let mut space = |taken: f32| calcs.fit(taken, [0.0, f32::INFINITY]).into();
        let mut new = (*style).clone();
        let stretches = limits.stretches;
        if stretches.min.width || stretches.max.width {
            let width = space(margin.left + margin.right + edges.left + edges.right);
            let limits = [
                (&mut new.min_size, stretches.min),
                (&mut new.max_size, stretches.max),
            ];
            for (limit, _) in limits.into_iter().filter(|(_, stretches)| stretches.width) {
                limit.width = width;
            }
        }
        if stretches.min.height || stretches.max.height {
            let height = space(top + bottom + edges.top + edges.bottom);
            let limits = [
                (&mut new.min_size, stretches.min),
                (&mut new.max_size, stretches.max),
            ];
            for (limit, _) in limits.into_iter().filter(|(_, stretches)| stretches.height) {
                limit.height = height;
            }
        }
        if new != *style {
            self[id].style = Rc::new(new);
            self[id].cache.clear();
        }
    }

    /// Holds the height that a box gets, or that its style asks for, between the
    /// limits that its content gives. Says whether `percentage_height` is set.
    pub fn limit_height(
        &mut self,
        id: Id,
        input: &mut LayoutInput,
        block: Option<&BlockContext<'_>>,
    ) -> bool {
        let node = &self[id];
        let Some(limits) = node.limits.filter(|limits| limits.height != NO_LIMITS) else {
            return false;
        };
        if node.measures_content
            || input.run_mode == RunMode::ComputeSize && input.axis == RequestedAxis::Horizontal
        {
            return false;
        }
        // A column gives its items their heights by those limits.
        let known = input.known_dimensions;
        let is_item_of_column = !node.style.position.is_out_of_flow()
            && node.parent.is_some_and(|parent| {
                let parent = &self[parent];
                matches!(parent.content, Content::Container)
                    && parent.style.display == Display::Flex
                    && matches!(
                        parent.style.flex_direction,
                        FlexDirection::Column | FlexDirection::ColumnReverse
                    )
            });
        if is_item_of_column && known.height.is_some() {
            return false;
        }
        let calcs = Rc::clone(&self.calcs);
        let resolve = |handle, basis| calcs.resolve(handle, basis);
        let style = Rc::clone(&node.style);
        let basis = input.parent_size.width;
        let edges = (style.padding.resolve_or_zero(basis, resolve)
            + style.border.resolve_or_zero(basis, resolve))
        .sum_axes();
        let outside = match style.box_sizing {
            BoxSizing::ContentBox => edges,
            BoxSizing::BorderBox => Size::ZERO,
        };
        let own = |size: Size<Option<f32>>| size.zip_map(outside, |a, b| a.map(|a: f32| a + b));
        let asked = own(style.size.maybe_resolve(input.parent_size, resolve));
        let inherent = input.sizing_mode == SizingMode::InherentSize;
        let Some(height) = known.height.or(asked.height.filter(|_| inherent)) else {
            return false;
        };
        let min = own(style.min_size.maybe_resolve(input.parent_size, resolve));
        let max = own(style.max_size.maybe_resolve(input.parent_size, resolve));
        // What stretches to a line or its containing block has that height already.
        if limits.stretches.min.height && min.height.is_none() && known.height.is_some() {
            return false;
        }
        let mut width = known.width.or(asked.width.filter(|_| inherent));
        let replaced = match &node.content {
            Content::Replaced(replaced) => Some(replaced.0),
            _ => None,
        };
        let content = match (style.aspect_ratio, width) {
            (Some(ratio), Some(width)) if replaced.is_none() => {
                taffy::in_64ths((width - outside.width) / ratio) + outside.height
            }
            (Some(_), None) if replaced.is_none() => height,
            _ => {
                // An image as wide as this height makes it goes by its own size.
                let ratio = replaced.and_then(|intrinsic| style.aspect_ratio.or(intrinsic.ratio));
                if let (Some(ratio), Some(known)) = (ratio, width)
                    && style.size.width.is_auto()
                    && ((known - edges.width) - (height - edges.height) * ratio).abs() < 0.5
                {
                    width = None;
                    input.known_dimensions.width = None;
                }
                let is_definite =
                    known.height.is_none() || input.known_dimensions_are_definite.height;
                self.content_height(id, input, block, width, is_definite.then_some(height))
            }
        };
        let most = if limits.height.max {
            Some(content)
        } else {
            max.height
        };
        let least = if limits.height.min {
            Some(content)
        } else {
            min.height
        };
        let limited = most.map_or(height, |most| height.min(most));
        let limited = least
            .map_or(limited, |least| limited.max(least))
            .max(edges.height);
        if known.height.is_none() {
            input.known_dimensions_are_definite.height = true;
        }
        input.known_dimensions.height = Some(limited);
        let differs = limited != height && input.known_dimensions_are_definite.height;
        if differs {
            self[id].percentage_height = Some(height);
        }
        differs
    }

    /// How high a box is by its content, in which percentages are of `height`.
    fn content_height(
        &mut self,
        id: Id,
        input: &LayoutInput,
        block: Option<&BlockContext<'_>>,
        width: Option<f32>,
        height: Option<f32>,
    ) -> f32 {
        let question = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::ContentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size {
                width,
                height: None,
            },
            known_dimensions_are_definite: Size {
                width: input.known_dimensions_are_definite.width,
                height: true,
            },
            available_space: Size {
                height: AvailableSpace::MaxContent,
                ..input.available_space
            },
            ..*input
        };
        let mut block = block.map(|block| BlockContext::again(&block.place()));
        self[id].measures_content = true;
        self[id].percentage_height = height;
        // The lines that count are for the layout after this.
        let lines = self.clamp;
        // Nothing gets its place here, whatever it is asked.
        let placing = std::mem::replace(&mut self.placing, false);
        let output = match self[id].clamps {
            Some(count) => self.compute_clamped(id, question, block.as_mut(), count),
            None => self.compute_uncached(id, question, block.as_mut()),
        };
        self.placing = placing;
        self.clamp = lines;
        self[id].percentage_height = None;
        self[id].measures_content = false;
        output.size.height
    }
}

/// The box around those that `stretch`.
#[derive(Clone, Copy)]
struct Around {
    /// Of its content box, if it is known.
    width: Option<f32>,
    /// Whether margins of its children go out of it above and below.
    lets_out: Line<bool>,
}
