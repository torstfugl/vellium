// SPDX-License-Identifier: MIT
//! `min-width` and `max-width` by content: `min-content`, `max-content` and
//! `fit-content`. Taffy takes lengths there. Before a box lays out or measures
//! its children, those with such a limit are measured, and their style gets the
//! length. The widths are kept with the answers of the box, so that content which
//! stays is not measured again. Content that changes always has the box around
//! such a one lay out again.
use std::rc::Rc;

use taffy::{
    AvailableSpace, BoxSizing, Dimension, LayoutInput, LengthPercentageAuto, Line, RequestedAxis,
    RunMode, Size, SizingMode,
    prelude::TaffyAuto,
    style::{ExpandedLengthPercentage, ExpandedLengthPercentageAuto},
};

use crate::{
    Id,
    css::stylo::{ComputedValues, MaxSize, Size as CssSize},
    tree::{BoxTree, Content},
};

/// A width that comes from content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keyword {
    Min,
    Max,
    Fit,
}

/// The limits of a box that come from its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    min: Option<Keyword>,
    max: Option<Keyword>,
}

impl Limits {
    pub fn of(css: &ComputedValues, content: &Content) -> Option<Self> {
        let position = css.get_position();
        let min = match position.min_width {
            CssSize::MinContent => Some(Keyword::Min),
            CssSize::MaxContent => Some(Keyword::Max),
            CssSize::FitContent => Some(Keyword::Fit),
            _ => None,
        };
        let max = match position.max_width {
            MaxSize::MinContent => Some(Keyword::Min),
            MaxSize::MaxContent => Some(Keyword::Max),
            MaxSize::FitContent => Some(Keyword::Fit),
            _ => None,
        };
        let sized = matches!(
            content,
            Content::Container
                | Content::Table(_)
                | Content::Captioned
                | Content::Replaced(_)
                | Content::Control(_)
        );
        (sized && (min.is_some() || max.is_some())).then_some(Self { min, max })
    }
}

impl BoxTree<'_> {
    /// Gives the children of a box the lengths of their limits.
    pub fn resolve_limits(&mut self, id: Id) {
        // The segments of a stack each do that for the children they lay out.
        if !self.boxes.has_limits || self[id].stack.is_some() {
            return;
        }
        for index in 0..self[id].children.len() {
            let child = self[id].children[index];
            if let Some(limits) = self[child].limits {
                self.resolve_limits_of(child, limits);
            }
        }
    }

    fn resolve_limits_of(&mut self, id: Id, limits: Limits) {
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
        let mut widths = kept.content.as_deref().copied().unwrap_or_default();
        let mut width = |tree: &mut Self, space: AvailableSpace| {
            let slot = &mut widths[usize::from(space == AvailableSpace::MaxContent)];
            *slot.get_or_insert_with(|| (tree.content_width(id, space) - edges).max(0.0))
        };
        let min = limits.min.map(|keyword| match keyword {
            Keyword::Min => LengthPercentageAuto::length(width(self, AvailableSpace::MinContent)),
            Keyword::Max => LengthPercentageAuto::length(width(self, AvailableSpace::MaxContent)),
            Keyword::Fit => {
                let least = width(self, AvailableSpace::MinContent);
                let most = width(self, AvailableSpace::MaxContent);
                Rc::make_mut(&mut self.calcs)
                    .fit(least, most, edges + margins)
                    .into()
            }
        });
        // A box is no wider than the space it has unless it says so, which makes
        // `fit-content` the same as `max-content` here.
        let max = limits.max.map(|keyword| {
            LengthPercentageAuto::length(match keyword {
                Keyword::Min => width(self, AvailableSpace::MinContent),
                Keyword::Max | Keyword::Fit => width(self, AvailableSpace::MaxContent),
            })
        });
        let new = (own.0, min.unwrap_or(own.1), max.unwrap_or(own.2));
        self.set_widths(id, new);
        let cache = &mut self[id].cache;
        *cache = if new == own { kept } else { Default::default() };
        cache.content = Some(Box::new(widths));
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
}
