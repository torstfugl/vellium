// SPDX-License-Identifier: MIT
//! A fieldset with a legend, which stands on the border at the top.
//!
//! As in Chromium, the fieldset lays its other contents out as if its border
//! reached down to the end of the legend, and the legend comes above them.

use std::rc::Rc;

use style::{
    computed_values::float::T as Float, values::specified::box_::PositionProperty as Position,
    values::specified::text::TextAlignKeyword as Align,
};
use taffy::{
    AvailableSpace, BoxSizing, Dimension, Layout, LayoutInput, LayoutOutput, LayoutPartialTree,
    LengthPercentage, LengthPercentageAuto, Line, MaybeResolve, OofCandidates, Point, Rect,
    RequestedAxis, ResolveOrZero, RunMode, ScrollableOverflow, Size, SizingMode,
};
use vellium_mirror::Document;
use vellium_types::{NodeId, fragment::LegendGap};

use crate::{
    Id,
    tree::{BoxTree, Content},
};

/// The legend of a fieldset, its first child.
#[derive(Debug)]
pub(crate) struct Legend {
    /// Where the border ends for the other contents, and for boxes placed
    /// against the fieldset.
    end: f32,
    /// What the legend covers of the border.
    pub gap: LegendGap,
    /// The boxes in the legend that something around the fieldset may place.
    candidates: OofCandidates,
    /// Whether the height leaves out the other contents, which are in a box as high as
    /// they are then, with the padding after them.
    is_contained: bool,
}

/// Whether an element is the child that a fieldset shows on its border.
pub(crate) fn is_rendered_legend(document: &Document, node: NodeId) -> bool {
    let is_legend = |node| {
        document.html_element(node) == Some("legend")
            && document.computed_style(node).is_some_and(|style| {
                let display = style.get_display();
                !display.is_none()
                    && !display.is_contents()
                    && !matches!(
                        style.get_box().position,
                        Position::Absolute | Position::Fixed
                    )
                    && matches!(style.get_box().float, Float::None)
            })
    };
    is_legend(node)
        && document.parent(node).is_some_and(|parent| {
            document.html_element(parent) == Some("fieldset")
                && document
                    .children(parent)
                    .unwrap_or_default()
                    .iter()
                    .find(|&&child| is_legend(child))
                    == Some(&node)
        })
}

impl BoxTree<'_> {
    /// Takes the legend out of the contents of a new fieldset.
    pub fn set_legend(&mut self, id: Id, document: &Document) {
        let children = &self[id].children;
        let at = children.iter().position(|&child| {
            let child = &self[child];
            !child.anonymous
                && matches!(child.content, Content::Container)
                && is_rendered_legend(document, child.owner)
        });
        if let Some(at) = at {
            self[id].children[..=at].rotate_right(1);
            self[id].legend = Some(Box::new(Legend {
                end: 0.0,
                gap: LegendGap::default(),
                candidates: OofCandidates::new(),
                is_contained: false,
            }));
        }
    }

    pub fn compute_fieldset(
        &mut self,
        id: Id,
        mut input: LayoutInput,
        layout: impl Fn(&mut Self, LayoutInput) -> LayoutOutput,
    ) -> LayoutOutput {
        let legend = self[id].children[0];
        let calcs = Rc::clone(&self.calcs);
        let resolve = |handle, basis| calcs.resolve(handle, basis);
        let style = Rc::clone(&self[id].style);
        let basis = input.parent_size.width;
        let padding = style.padding.resolve_or_zero(basis, resolve);
        let border = style.border.resolve_or_zero(basis, resolve);
        let around = (padding + border).horizontal_axis_sum();
        let margin = self[legend].style.margin;
        // The legend counts as little as the other contents with size containment.
        let css = self[id].css.as_deref();
        let is_contained = css.map_or([false; 2], crate::css::size_containment);

        if input.known_dimensions.width.is_none() {
            let question = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                ..input
            };
            let mut width = layout(self, question).size.width;
            if !is_contained[0] && style.size.width.maybe_resolve(basis, resolve).is_none() {
                let edges = margin.resolve_or_zero(None, resolve).horizontal_axis_sum();
                let space = match input.available_space.width {
                    AvailableSpace::Definite(width) => {
                        AvailableSpace::Definite((width - around - edges).max(0.0))
                    }
                    open => open,
                };
                let own = self
                    .compute_child_layout(
                        legend,
                        question_of_legend(space, None, question.run_mode),
                    )
                    .size
                    .width;
                let max = style.max_size.width.maybe_resolve(basis, resolve);
                let max = max.map_or(f32::INFINITY, |max: f32| match style.box_sizing {
                    BoxSizing::ContentBox => max + around,
                    BoxSizing::BorderBox => max,
                });
                width = width.max((own + edges + around).min(max));
            }
            if input.run_mode == RunMode::ComputeSize && input.axis == RequestedAxis::Horizontal {
                return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
            }
            input.known_dimensions.width = Some(width);
            input.known_dimensions_are_definite.width = true;
        }

        let mut contained_height = None;
        if is_contained[1] && input.known_dimensions.height.is_none() {
            let question = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Both,
                ..input
            };
            let size = layout(self, question).size;
            if input.run_mode == RunMode::ComputeSize {
                return LayoutOutput::from_outer_size(size);
            }
            contained_height = Some(size.height);
            input.known_dimensions.height = contained_height;
        } else if is_contained[1] {
            // The legend does not make a given height larger either.
            contained_height = input.known_dimensions.height;
        }

        let width = input.known_dimensions.width.expect("a width by now");
        let content = (width - around).max(0.0);
        let margin = margin.resolve_or_zero(Some(content), resolve);
        let space = AvailableSpace::Definite((content - margin.horizontal_axis_sum()).max(0.0));
        let edges = (padding + border).vertical_axis_sum();
        let height = if input.known_dimensions_are_definite.height {
            input.known_dimensions.height.map(|height| height - edges)
        } else {
            let own = style.size.height;
            own.maybe_resolve(input.parent_size.height, resolve)
                .map(|height: f32| match style.box_sizing {
                    BoxSizing::ContentBox => height,
                    BoxSizing::BorderBox => height - edges,
                })
        };
        let mut question = question_of_legend(space, Some(content), input.run_mode);
        question.parent_size.height = height.map(|height| height.max(0.0));
        let mut output = self.compute_child_layout(legend, question);
        let size = output.size;
        // The margin above it does not count.
        let top = ((border.top - size.height) / 2.0).max(0.0);
        let end = border.top.max(top + size.height + margin.bottom);

        // The contents see the end of the legend as that of the border. A size
        // of the content box is that beside the real border.
        let longer = end - border.top;
        let changed = Rc::make_mut(&mut self[id].style);
        changed.border.top = LengthPercentage::length(end);
        if changed.box_sizing == BoxSizing::ContentBox {
            let basis = input.parent_size.height;
            let less = |size: f32| (size - longer).max(0.0);
            if let Some(height) = style.size.height.maybe_resolve(basis, resolve) {
                changed.size.height = Dimension::length(less(height));
            }
            for (side, own) in [
                (&mut changed.min_size, style.min_size),
                (&mut changed.max_size, style.max_size),
            ] {
                if let Some(height) = own.height.maybe_resolve(basis, resolve) {
                    side.height = LengthPercentageAuto::length(less(height));
                }
            }
        }

        if input.run_mode == RunMode::PerformLayout {
            let rtl = style.direction.is_rtl();
            let free = (content - size.width).max(0.0);
            let auto = self[legend].style.margin.map(|side| side.is_auto());
            let (before, after, auto) = if rtl {
                (margin.right, margin.left, [auto.right, auto.left])
            } else {
                (margin.left, margin.right, [auto.left, auto.right])
            };
            let css = self[legend].css.clone();
            let align = css.map(|css| css.get_inherited_text().text_align);
            let to_end = if rtl { Align::Left } else { Align::Right };
            // As Chromium has it, also where margins count twice.
            let shift = match (auto, align) {
                _ if free == 0.0 => 0.0,
                ([true, true], _) => free / 2.0,
                ([true, false], _) => free - after,
                ([false, true], _) => 0.0,
                (_, Some(Align::Center)) => free / 2.0,
                (_, Some(align)) if align == to_end => free - after,
                _ => 0.0,
            };
            let from_start = before + shift;
            let node = &self[legend];
            let known = Size {
                width: Some(content),
                height: None,
            };
            let moved = crate::relative_offset(&node.style, known, rtl, &calcs);
            let left = border.left
                + padding.left
                + if rtl {
                    content - size.width - from_start
                } else {
                    from_start
                };
            let location = Point {
                x: left + moved.x,
                y: top + moved.y,
            };
            let layout = Layout {
                order: 0,
                location,
                size,
                scrollable_overflow_rect: output.scrollable_overflow_rect,
                scrollbar_size: Size::ZERO,
                padding: node.style.padding.resolve_or_zero(Some(content), resolve),
                border: node.style.border.resolve_or_zero(Some(content), resolve),
                margin,
            };
            self.set_unrounded_layout(legend, &layout);
            output.oof_candidates.translate(location);
            let rare = self[id].legend.as_mut().expect("a legend");
            rare.end = end;
            rare.is_contained = is_contained[1] && style.size.height.is_auto();
            rare.candidates = output.oof_candidates;
            rare.gap = LegendGap {
                inset: ((size.height - border.top) / 2.0).max(0.0),
                border: border.top,
                left,
                width: size.width,
                height: size.height.max(border.top),
                content: vellium_types::Size::default(),
            };
        }
        let mut output = layout(self, input);
        if let Some(height) = contained_height {
            // It can end above its legend.
            output.size.height = height;
        }
        self[id].style = style;
        output
    }

    /// Adds what comes out of the legend to that of the other contents.
    pub fn add_legend(&mut self, id: Id, basis: Option<f32>, output: &mut LayoutOutput) {
        if self[id].legend.is_none() {
            return;
        }
        let legend = self[id].legend.as_mut().expect("a legend");
        let mut candidates = std::mem::replace(&mut legend.candidates, OofCandidates::new());
        output.oof_candidates.append(&mut candidates);
        let overflow = output.scrollable_overflow_rect;
        let is_contained = legend.is_contained;
        let bottom = if is_contained {
            self.flow_end(id, basis, output)
        } else {
            0.0
        };
        let resolve = |handle, basis| self.calcs.resolve(handle, basis);
        let padding = self[id].style.padding.resolve_or_zero(basis, resolve);
        let legend = self[id].legend.as_mut().expect("a legend");
        // The box of the other contents has room for its padding at least.
        let least = bottom.max(padding.vertical_axis_sum());
        legend.gap.content = vellium_types::Size {
            width: overflow.rect().right,
            height: overflow.rect().bottom.max(least),
        };
        let (end, top) = (legend.end, legend.gap.border);
        let node = &self[self[id].children[0]];
        let area = crate::stacks::contribution(node, node.layout.scrollable_overflow_rect.rect());
        let left = self[id].style.border.left;
        let left = left.resolve_or_zero(None, |handle, basis| self.calcs.resolve(handle, basis));
        let at = node.layout.location;
        if crate::reach::scrolls(&self[id].style) {
            // The legend is beside what the fieldset scrolls.
            output.scrollable_overflow_rect = moved_down(overflow, end - top);
            return;
        }
        // Whatever is around the fieldset knows of its own border only.
        output.scrollable_overflow_rect = union(
            moved_down(overflow, end - top),
            Rect {
                left: area.left + at.x - left,
                right: area.right + at.x - left,
                top: area.top + at.y - top,
                bottom: area.bottom + at.y - top,
            },
        );
    }

    /// Places the boxes that are out of the flow. They count in what a fieldset scrolls.
    pub fn place_others(&mut self, id: Id, output: &mut LayoutOutput) {
        if self[id].legend.is_none() {
            taffy::compute_oof_layout(self, id, output);
            return;
        }
        let overflow = output.scrollable_overflow_rect;
        output.scrollable_overflow_rect =
            ScrollableOverflow::new(Rect::ZERO, overflow.is_reversed());
        taffy::compute_oof_layout(self, id, output);
        let placed = output.scrollable_overflow_rect.rect();
        output.scrollable_overflow_rect = union(overflow, placed);
        let legend = self[id].legend.as_mut().expect("a legend");
        let content = &mut legend.gap.content;
        content.width = content.width.max(placed.right);
        content.height = content.height.max(placed.bottom);
    }

    /// Counts the legend as border in the layout of a fieldset.
    pub fn include_legend(&mut self, id: Id) {
        let node = &mut self[id];
        if let Some(legend) = &node.legend {
            let down = legend.gap.border - legend.end;
            node.layout.border.top = legend.end;
            let overflow = moved_down(node.layout.scrollable_overflow_rect, down);
            let mut rect = overflow.rect();
            if crate::reach::scrolls(&node.style) && !overflow.is_reversed().y {
                rect.top = rect.top.max(0.0);
            }
            node.layout.scrollable_overflow_rect =
                ScrollableOverflow::new(rect, overflow.is_reversed());
        }
    }
}

fn union(overflow: ScrollableOverflow, other: Rect<f32>) -> ScrollableOverflow {
    ScrollableOverflow::new(overflow.rect().union(other), overflow.is_reversed())
}

fn moved_down(overflow: ScrollableOverflow, by: f32) -> ScrollableOverflow {
    let mut rect = overflow.rect();
    rect.top += by;
    rect.bottom += by;
    // It always holds the origin of the box.
    ScrollableOverflow::new(rect.union(Rect::ZERO), overflow.is_reversed())
}

fn question_of_legend(
    width: AvailableSpace,
    parent: Option<f32>,
    run_mode: RunMode,
) -> LayoutInput {
    LayoutInput {
        run_mode,
        sizing_mode: SizingMode::InherentSize,
        axis: match parent {
            Some(_) => RequestedAxis::Both,
            None => RequestedAxis::Horizontal,
        },
        known_dimensions: Size::NONE,
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size {
            width: parent,
            height: None,
        },
        available_space: Size {
            width,
            height: AvailableSpace::MaxContent,
        },
        vertical_margins_are_collapsible: Line::FALSE,
    }
}
