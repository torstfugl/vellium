// SPDX-License-Identifier: MIT
use std::{rc::Rc, slice};

use style::Atom;
use taffy::prelude::*;
use taffy::{
    BlockContainerStyle, BlockContext, BoxGenerationMode, BoxSizing, CacheTree, CalcHandle,
    Contain, ContainingBlockClaims, CoreStyle, DetailedLayoutInfo, FlexboxContainerStyle,
    FloatRecord, FloatShape, GridContainerStyle, Layout, LayoutBlockContainer,
    LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, MaybeResolve, MinMax, Overflow, ResolveOrZero, TraversePartialTree,
};
use vellium_types::fragment::FragmentKind;

use crate::{
    clamp::{Clamp, Used},
    float_shapes::{FloatBox, float_shape, has_shape},
    limits::{NO_LIMITS, NO_STRETCH},
    results::{Answer, Question, Subgrid},
    tree::{BoxTree, Content, Footing},
};

type CssStyle = Style<Atom>;
type Id = taffy::NodeId;

#[derive(Clone, Copy)]
pub(crate) struct Container<'a> {
    style: &'a CssStyle,
    claims: ContainingBlockClaims,
    without_ratio: bool,
    /// Its height is that of its content, whatever the limits.
    without_limits: MinMax<bool, bool>,
}

macro_rules! forward {
    ($trait:ident; $($name:ident -> $result:ty),+ $(,)?) => {
        $(fn $name(&self) -> $result { $trait::$name(self.style) })+
    };
}

impl CoreStyle for Container<'_> {
    type CustomIdent = Atom;
    fn is_containing_block(&self) -> ContainingBlockClaims {
        self.claims
    }
    fn aspect_ratio(&self) -> Option<f32> {
        self.style.aspect_ratio.filter(|_| !self.without_ratio)
    }

    fn min_size(&self) -> Size<LengthPercentageAuto> {
        let mut size = self.style.min_size;
        if self.without_limits.min {
            size.height = LengthPercentageAuto::AUTO;
        }
        size
    }
    fn max_size(&self) -> Size<LengthPercentageAuto> {
        let mut size = self.style.max_size;
        if self.without_limits.max {
            size.height = LengthPercentageAuto::AUTO;
        }
        size
    }

    forward!(CoreStyle;
        box_generation_mode -> BoxGenerationMode,
        is_block -> bool,
        is_compressible_replaced -> bool,
        is_replaced -> bool,
        box_sizing -> taffy::BoxSizing,
        direction -> taffy::Direction,
        overflow -> taffy::Point<Overflow>,
        scrollbar_width -> f32,
        position -> Position,
        inset -> Rect<LengthPercentageAuto>,
        size -> Size<Dimension>,
        margin -> Rect<LengthPercentageAuto>,
        padding -> Rect<LengthPercentage>,
        border -> Rect<LengthPercentage>,
        contain -> Contain,
    );
}

impl BlockContainerStyle for Container<'_> {
    forward!(BlockContainerStyle;
        text_align -> taffy::TextAlign,
        align_content -> AlignContent,
        justify_items -> AlignItems,
    );
}

impl FlexboxContainerStyle for Container<'_> {
    forward!(FlexboxContainerStyle;
        flex_direction -> FlexDirection,
        flex_wrap -> FlexWrap,
        flex_line_count -> u16,
        gap -> Size<LengthPercentage>,
        align_content -> AlignContent,
        align_items -> AlignItems,
        justify_content -> JustifyContent,
    );
}

impl GridContainerStyle for Container<'_> {
    type Repetition<'a>
        = <CssStyle as GridContainerStyle>::Repetition<'a>
    where
        Self: 'a;
    type TemplateTrackList<'a>
        = <CssStyle as GridContainerStyle>::TemplateTrackList<'a>
    where
        Self: 'a;
    type AutoTrackList<'a>
        = <CssStyle as GridContainerStyle>::AutoTrackList<'a>
    where
        Self: 'a;
    type TemplateLineNames<'a>
        = <CssStyle as GridContainerStyle>::TemplateLineNames<'a>
    where
        Self: 'a;
    type GridTemplateAreas<'a>
        = <CssStyle as GridContainerStyle>::GridTemplateAreas<'a>
    where
        Self: 'a;

    forward!(GridContainerStyle;
        grid_template_rows -> Option<Self::TemplateTrackList<'_>>,
        grid_template_columns -> Option<Self::TemplateTrackList<'_>>,
        grid_auto_rows -> Self::AutoTrackList<'_>,
        grid_auto_columns -> Self::AutoTrackList<'_>,
        grid_template_areas -> Option<Self::GridTemplateAreas<'_>>,
        grid_template_area_row_count -> u16,
        grid_template_area_column_count -> u16,
        grid_template_column_names -> Option<Self::TemplateLineNames<'_>>,
        grid_template_row_names -> Option<Self::TemplateLineNames<'_>>,
        grid_auto_flow -> GridAutoFlow,
        gap -> Size<LengthPercentage>,
        align_content -> AlignContent,
        align_items -> AlignItems,
        justify_content -> JustifyContent,
        justify_items -> AlignItems,
    );
}

impl TraversePartialTree for BoxTree<'_> {
    type ChildIter<'a>
        = std::iter::Copied<slice::Iter<'a, Id>>
    where
        Self: 'a;

    fn child_ids(&self, id: Id) -> Self::ChildIter<'_> {
        self.layout_children(id).iter().copied()
    }
    fn child_count(&self, id: Id) -> usize {
        self.layout_children(id).len()
    }
    fn get_child_id(&self, id: Id, child: usize) -> Id {
        self.layout_children(id)[child]
    }
}

impl LayoutPartialTree for BoxTree<'_> {
    type CoreContainerStyle<'a>
        = Container<'a>
    where
        Self: 'a;
    type CustomIdent = Atom;

    fn get_core_container_style(&self, id: Id) -> Self::CoreContainerStyle<'_> {
        let node = &self[id];
        Container {
            style: &node.style,
            claims: node.claims,
            without_ratio: node.without_ratio,
            without_limits: node.without_height_limits(),
        }
    }
    fn resolve_calc_value(&self, handle: CalcHandle, basis: f32) -> f32 {
        self.calcs.resolve(handle, basis)
    }
    fn scrollbars_in_border(&self, id: Id) -> Size<f32> {
        let gutter = self[id].gutter;
        Size {
            width: gutter.left + gutter.right,
            height: gutter.bottom,
        }
    }
    fn content_limits(&self, id: Id) -> MinMax<bool, bool> {
        self[id].limits.map_or(NO_LIMITS, |limits| limits.height)
    }
    fn grows_from_ratio(&self, id: Id) -> Size<bool> {
        let node = &self[id];
        let grows = node.style.aspect_ratio.is_some()
            && !node.without_ratio
            && matches!(node.content, Content::Container);
        Size {
            width: grows,
            height: grows && self.has_height_by_ratio(id),
        }
    }
    fn stretch_limits(&self, id: Id) -> MinMax<Size<bool>, Size<bool>> {
        self[id]
            .limits
            .map_or(NO_STRETCH, |limits| limits.stretches)
    }
    fn percentage_height(&self, id: Id) -> Option<f32> {
        self[id].percentage_height
    }
    fn set_unrounded_layout(&mut self, id: Id, layout: &Layout) {
        let old = std::mem::replace(&mut self[id].layout, *layout);
        self.include_legend(id);
        // Auto margins also take the space that comes or goes after a box.
        if old.margin != layout.margin {
            self.boxes.mark_stale(id);
        }
        if !self.anchors.is_used() {
            return;
        }
        if old.location != layout.location {
            self.anchors.note_moved(id);
        } else if old.size != layout.size {
            self.anchors.note_resized(id);
        }
    }
    fn compute_child_layout(&mut self, id: Id, input: LayoutInput) -> LayoutOutput {
        self.compute(id, input, None)
    }
}

/// The output of a box with an overflow that has at least the box in it.
fn within_box(output: &LayoutOutput) -> LayoutOutput {
    let overflow = output.scrollable_overflow_rect;
    let rect = overflow.rect();
    let rect = Rect {
        right: rect.right.max(output.size.width),
        bottom: rect.bottom.max(output.size.height),
        ..rect
    };
    LayoutOutput {
        scrollable_overflow_rect: taffy::ScrollableOverflow::new(rect, overflow.is_reversed()),
        ..output.clone()
    }
}

/// Takes the heights out of a question that a box answers the same without. Flex boxes
/// in each other ask the inner ones once for each height that the outer ones try.
fn leave_out_height(input: &mut LayoutInput) {
    if input.run_mode != taffy::RunMode::ComputeSize {
        return;
    }
    input.available_space.height = taffy::AvailableSpace::MaxContent;
    input.parent_size.height = None;
    if input.axis == taffy::RequestedAxis::Horizontal {
        input.known_dimensions.height = None;
        input.known_dimensions_are_definite.height = true;
    }
}

impl BoxTree<'_> {
    pub(crate) fn compute(
        &mut self,
        id: Id,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        self.answer(id, input, block).0
    }

    /// The layout of a box, and what it did with the lines it could have.
    fn answer(
        &mut self,
        id: Id,
        mut input: LayoutInput,
        mut block: Option<&mut BlockContext<'_>>,
    ) -> (LayoutOutput, Option<Used>) {
        if fits_content_height(&self[id].style) {
            input.known_dimensions_are_definite.height = false;
        }
        let lines = self.lines_for(id, &input);
        let subgrid = self.subgrid(id);
        if lines.is_none()
            && subgrid.is_none()
            && !self[id].escapes.heeds_height
            && !self.without_shortcuts
        {
            leave_out_height(&mut input);
        }
        let in_block = block.as_ref().map(|block| block.place());
        let full = input.run_mode == taffy::RunMode::PerformLayout;
        self.counts.taffy_calls += 1;
        let known = self[id]
            .cache
            .get(&input, lines, subgrid.as_ref(), block.as_deref_mut());
        // Most boxes are asked the same again, and nothing around such a one that is
        // not in a block goes into the question.
        let asked = known
            .filter(|_| in_block.is_none())
            .map(|answer| Rc::clone(&answer.question));
        let known = known.map(|answer| (answer.output.clone(), answer.used));
        let question = asked.unwrap_or_else(|| {
            let question = Question {
                input,
                in_block,
                lines,
                subgrid,
            };
            self.questions.share(question)
        });
        if full && self.placing {
            self[id].asked = Some(Rc::clone(&question));
        }
        if let Some((output, used)) = known {
            self[id].cache.measured |= full && (self.measuring || !self.placing);
            self.counts.taffy_cache_hits += 1;
            self.pass_lines(id, &input, used);
            return (output, used);
        }
        if full {
            if self.is_segment(id) {
                self.counts.segments_recomputed += 1;
                // Its items can have moved.
                self.boxes.mark_stale(id);
            } else {
                self.counts.layouts_recomputed += 1;
                self.boxes.mark_laid_out(id);
            }
            if !self.placing {
                self.speculative.push(id);
            }
        }
        let outer = std::mem::replace(&mut self.placing, full);
        let around = self.clamp;
        let pass = self.pass;
        let output = loop {
            self.clamp = lines.map(Clamp::new);
            self.boxes.passes = self.boxes.passes.wrapping_add(1);
            self.pass = self.boxes.passes;
            let output = match self[id].clamps {
                Some(count) => self.compute_clamped(id, input, block.as_deref_mut(), count),
                None => self.compute_uncached(id, input, block.as_deref_mut()),
            };
            let again = block
                .as_mut()
                .is_some_and(|block| block.missed_floats() && block.restart_with_missed());
            if !again {
                break output;
            }
        };
        if full && lines.is_some() {
            self.note_end(id);
        }
        let floats = block.and_then(|block| block.finish());
        let used = self.clamp.map(|clamp| clamp.used());
        self.clamp = around;
        self.pass = pass;
        self.placing = outer;
        let answer = Answer {
            question,
            output: output.clone(),
            floats,
            used,
            pass,
        };
        let measures = self.measuring || !self.placing;
        self[id].cache.store(answer, measures);
        self.pass_lines(id, &input, used);
        (output, used)
    }

    /// Lays a box out as its parent did before.
    pub fn ask(&mut self, id: Id, question: &Question) -> LayoutOutput {
        let mut block = question.in_block.as_ref().map(BlockContext::again);
        self.ask_in_flow(id, question, block.as_mut()).0
    }

    fn ask_in_flow(
        &mut self,
        id: Id,
        question: &Question,
        block: Option<&mut BlockContext<'_>>,
    ) -> (LayoutOutput, Option<Used>) {
        self.clamp = question.lines.map(Clamp::new);
        if question.subgrid.is_some() {
            self[id].subgrid.clone_from(&question.subgrid);
        }
        self.return_to_place(id);
        let answer = self.answer(id, question.input, block);
        self.leave_place(id);
        self.clamp = None;
        answer
    }

    /// Whether a box answers a question as it did before. What comes after it
    /// can be beside the floats in it.
    pub fn answers_alike(&mut self, id: Id, before: &Answer) -> bool {
        let mut block = before.question.in_block.as_ref().map(BlockContext::again);
        let (output, used) = self.ask_in_flow(id, &before.question, block.as_mut());
        // Text that is shorter than its box says nothing of that to the box around it.
        let same = if matches!(self[id].content, Content::Inline(_)) {
            within_box(&output) == within_box(&before.output)
        } else {
            output == before.output
        };
        // The mark on the last line that a box shows is up to that box.
        same && used == before.used
            && !used.is_some_and(|used| used.ends)
            && block.is_none_or(|mut block| {
                !block.missed_floats() && FloatRecord::is_like(&block.finish(), &before.floats)
            })
    }

    pub(crate) fn compute_uncached(
        &mut self,
        id: Id,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        if self[id].legend.is_some()
            && self[id].style.display != Display::None
            && input.run_mode != taffy::RunMode::PerformHiddenLayout
        {
            // It has a context of its own, so floats around it stay outside.
            return self
                .compute_fieldset(id, input, |tree, input| tree.compute_box(id, input, None));
        }
        if self[id].has_marker
            && self[id].style.display != Display::None
            && input.run_mode != taffy::RunMode::PerformHiddenLayout
        {
            return self.compute_marked(id, input, block);
        }
        self.compute_box(id, input, block)
    }

    pub(crate) fn compute_box(
        &mut self,
        id: Id,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let Some(style) = self.style_to_measure(id, &input) else {
            return self.compute_sized(id, input, block);
        };
        let own = std::mem::replace(&mut self[id].style, style);
        let output = self.compute_sized(id, input, block);
        self[id].style = own;
        output
    }

    /// The style that a box has while it is as wide as its content.
    fn style_to_measure(
        &self,
        id: Id,
        input: &LayoutInput,
    ) -> Option<Rc<taffy::Style<style::Atom>>> {
        let style = self[id].measured_style.as_ref()?;
        let resolve = |handle, basis| self.calcs.resolve(handle, basis);
        let is_open = input.run_mode == taffy::RunMode::ComputeSize
            && input.known_dimensions.width.is_none()
            && !matches!(input.available_space.width, AvailableSpace::Definite(_))
            && (style.size.width)
                .maybe_resolve(input.parent_size.width, resolve)
                .is_none();
        is_open.then(|| Rc::clone(style))
    }

    fn compute_sized(
        &mut self,
        id: Id,
        mut input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let tree = self;
        let display = tree[id].style.display;
        if display == Display::None || input.run_mode == taffy::RunMode::PerformHiddenLayout {
            return taffy::compute_hidden_layout(tree, id);
        }
        tree.resolve_limits(id, &input);
        if input.run_mode == taffy::RunMode::PerformLayout {
            // A fresh layout places the children unshifted.
            tree[id].content_offset = 0.0;
        }
        let mut limited = tree.limit_height(id, &mut input, block.as_deref());
        let mut contained_height = None;
        if let Some(known) = tree.size_contained(id, &input) {
            if input.run_mode == taffy::RunMode::ComputeSize
                && known.width.is_some()
                && known.height.is_some()
            {
                return LayoutOutput::from_outer_size(known.map(Option::unwrap_or_default));
            }
            // The contents lay out inside the empty box's size and
            // overflow it. Percentages do not go by a height that is
            // `auto` in spite of that.
            let open = input.known_dimensions.height.is_none() && !tree.has_set_height(id, &input);
            input.known_dimensions = known;
            let is_column = matches!(
                tree[id].style.flex_direction,
                FlexDirection::Column | FlexDirection::ColumnReverse
            );
            if open && display == Display::Flex && is_column {
                // The items neither shrink nor move to fit in that height.
                contained_height = input.known_dimensions.height.take();
            } else if open {
                input.known_dimensions_are_definite.height = false;
            }
        }
        if block.is_none()
            && let Some(width) = tree.fit_content_width(id, &input)
        {
            if input.run_mode == taffy::RunMode::ComputeSize
                && input.axis == taffy::RequestedAxis::Horizontal
            {
                return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
            }
            input.known_dimensions.width = Some(width);
            input.known_dimensions_are_definite.width = true;
        }
        if let Some(height) = tree.height_by_ratio(id, &input, block.as_deref()) {
            input.known_dimensions.height = Some(height);
            input.known_dimensions_are_definite.height = true;
            limited = true;
        }
        let mut output = match &tree[id].content {
            Content::Inline(_) => {
                tree.anchors.note_moved(id);
                tree.inline_layout(id, input, block)
            }
            Content::Part(_) | Content::Column(_) => {
                unreachable!("a table lays out its rows and columns")
            }
            Content::InlineEdge(_) | Content::InlineMark(_) => {
                unreachable!("inline edges are measured by Parley")
            }
            Content::Replaced(replaced) => {
                let (intrinsic, replacement) = &**replaced;
                let intrinsic = *intrinsic;
                let marker = match replacement {
                    crate::tree::Replacement::Marker(marker, baseline) => {
                        Some((marker.area, *baseline))
                    }
                    _ => None,
                };
                let has_only_svg_ratio = matches!(replacement, crate::tree::Replacement::Svg)
                    && intrinsic.width.is_none()
                    && intrinsic.height.is_none()
                    && intrinsic.ratio.is_some();
                let calcs = Rc::clone(&tree.calcs);
                let style = &*tree[id].style_of_atom();
                let resolve = |handle, basis| calcs.resolve(handle, basis);
                let specified = style.size.maybe_resolve(input.parent_size, resolve);
                let constrained = input.known_dimensions.or(specified);
                let around = if style.box_sizing == BoxSizing::BorderBox {
                    let basis = input.parent_size.width;
                    let padding = style.padding.resolve_or_zero(basis, resolve);
                    (padding + style.border.resolve_or_zero(basis, resolve)).sum_axes()
                } else {
                    Size::ZERO
                };
                let limit = |size: Size<LengthPercentageAuto>| {
                    let limits = size.maybe_resolve(input.parent_size, resolve);
                    limits.zip_map(around, |limit, around| {
                        limit.map(|limit: f32| (limit - around).max(0.0))
                    })
                };
                let [min, max] = [limit(style.min_size), limit(style.max_size)];
                let mut output = taffy::compute_leaf_layout(
                    input,
                    style,
                    Size::ZERO,
                    resolve,
                    |_, available| {
                        let known = Size {
                            width: constrained
                                .width
                                .and_then(|_| available.width.into_option()),
                            height: constrained
                                .height
                                .and_then(|_| available.height.into_option()),
                        };
                        // A ratio-only inline SVG has no intrinsic contribution
                        // when its percentage width is unresolved.
                        if has_only_svg_ratio && known == Size::NONE {
                            Size::ZERO
                        } else {
                            let size = crate::replaced_size(intrinsic, known);
                            crate::limited_size(size, known == Size::NONE, min, max)
                        }
                    },
                );
                // The content is as large as its box, whatever its own size.
                output.scrollable_overflow_rect = taffy::ScrollableOverflow::ZERO;
                if let Some((area, baseline)) = marker {
                    output.baselines.first = Some(baseline);
                    output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
                        Rect {
                            left: 0.0,
                            right: area.max_x(),
                            top: area.origin.y.min(0.0),
                            bottom: area.max_y().max(0.0),
                        },
                        taffy::Point { x: false, y: false },
                    );
                }
                output
            }
            Content::Control(_) => crate::controls::compute(tree, id, input),
            Content::Table(_) => crate::table::compute(tree, id, input),
            Content::Captioned => crate::table::captioned::compute(tree, id, input),
            Content::Container => match display {
                Display::Flex => taffy::compute_flexbox_layout(tree, id, input),
                Display::Grid => taffy::compute_grid_layout(tree, id, input),
                _ => tree.compute_stack(id, input, block),
            },
            Content::Segment(_) => tree.compute_segment(id, input, block),
        };
        if let Some(height) = contained_height {
            output.size.height = height;
        }
        if limited {
            tree[id].percentage_height = None;
        }
        if input.run_mode == taffy::RunMode::PerformLayout {
            if matches!(tree[id].content, Content::Container) {
                tree.measure_scrolled(id, input.parent_size.width, &mut output);
            }
            tree.add_legend(id, input.parent_size.width, &mut output);
            if tree[id].has_marker {
                tree.place_marker(id, &input, &mut output);
            }
            tree.reach_moved_children(id, input.parent_size.width, &mut output);
            tree.place_others(id, &mut output);
            if matches!(display, Display::Block | Display::FlowRoot)
                && matches!(tree[id].content, Content::Container | Content::Segment(_))
                && !tree[id].style.contain.suppresses_baseline()
            {
                let children = tree.layout_children(id);
                let end = tree.clamp.and_then(|clamp| clamp.end);
                let mut children = children.iter().rev().peekable();
                while end.is_some() && children.next_if(|&&child| Some(child) != end).is_some() {}
                let last = children.find_map(|&child| {
                    let child = &tree[child];
                    // Like Chromium, a table gives no baseline to the
                    // block around it, so an inline-block keeps the
                    // baseline of a line box before the table.
                    if child.style.position.is_out_of_flow()
                        || child.style.float.is_floated()
                        || matches!(child.content, Content::Table(_) | Content::Captioned)
                    {
                        return None;
                    }
                    if child.style.overflow.y.is_scroll_container() {
                        // A block that scrolls has it at its bottom margin edge.
                        let layout = &child.layout;
                        let end = layout.location.y + layout.size.height + layout.margin.bottom;
                        return (child.style.display != Display::Flex
                            && child.style.display != Display::Grid)
                            .then_some(end);
                    }
                    child
                        .inline_block_baseline(child.baselines)
                        .map(|baseline| child.layout.location.y + baseline)
                });
                // A list item without lines has that of its marker.
                output.baselines.last = last.or(output.baselines.last);
            }
            tree[id].baselines = output.baselines;
            tree[id].open_height =
                contained_height.is_some() || !input.known_dimensions_are_definite.height;
        }
        if tree.is_inline_generated(id) {
            tree.fit_to_text(id, &input, &mut output);
        }
        output
    }

    /// Whether the style of a box gives it a height, whatever is in it.
    fn has_set_height(&self, id: Id, input: &LayoutInput) -> bool {
        let style = &self[id].style;
        let resolve = |handle, basis| self.calcs.resolve(handle, basis);
        let height: Option<f32> = style
            .size
            .height
            .maybe_resolve(input.parent_size.height, resolve);
        height.is_some() || style.aspect_ratio.is_some()
    }

    /// Size containment: a box contained in an axis takes the size it would
    /// have with no contents in that axis (CSS Contain 2 § 3.2). Returns the
    /// known dimensions to lay the contents out at, or `None` when the box
    /// is not size contained.
    fn size_contained(&mut self, id: Id, input: &LayoutInput) -> Option<Size<Option<f32>>> {
        // The paragraphs in a box have its style, but not its size.
        let css = self[id].css.as_deref()?;
        let [inline, block] = match &self[id].content {
            Content::Container => crate::css::size_containment(css),
            Content::Replaced(_) => crate::css::size_containment_of_atom(css),
            Content::Control(control) => {
                let contained = crate::css::size_containment_of_atom(css);
                // As in Chromium, fields keep the size that they have without text.
                let given = crate::css::size_of_contained(css);
                let keeps = control.is_field();
                [
                    contained[0] && (!keeps || given.width.is_some()),
                    contained[1] && (!keeps || given.height.is_some()),
                ]
            }
            _ => return None,
        };
        // A list box is as high as its rows, whatever is in it.
        let rows = match self[id].rows {
            Some(rows) if !block => rows.count as f32 * self.row_height(id).unwrap_or(rows.empty),
            _ => 0.0,
        };
        let block = block || rows > 0.0;
        // As in Chromium, a subgrid counts what is in it all the same.
        let inline = inline && self.subgrid(id).is_none();
        if !inline && !block {
            return None;
        }
        let css = self[id].css.as_deref()?;
        let contents = crate::css::size_of_contained(css);
        // A menu still has its arrow and a line.
        let least = match &self[id].content {
            Content::Control(control) => control.empty_menu(),
            _ => Size {
                width: 0.0,
                height: rows,
            },
        };
        let calcs = Rc::clone(&self.calcs);
        let resolve = |handle, basis| calcs.resolve(handle, basis);
        let bars = self.scrollbars_in_border(id);
        let mut empty =
            taffy::compute_leaf_layout(*input, &*self[id].style, bars, resolve, |_, _| {
                contents.unwrap_or(least)
            })
            .size;
        if !contents.both_axis_defined()
            && self[id].style.display == Display::Grid
            && matches!(self[id].content, Content::Container)
            && !self[id].is_fieldset
        {
            // An empty grid still has its explicit tracks. In Chromium that of a fieldset is a
            // box inside of it, and counts as little as other contents.
            let input = LayoutInput {
                run_mode: taffy::RunMode::ComputeSize,
                axis: taffy::RequestedAxis::Both,
                ..*input
            };
            let children = std::mem::take(&mut self[id].children);
            let tracks = taffy::compute_grid_layout(self, id, input).size;
            self[id].children = children;
            empty = Size {
                width: contents.width.map_or(tracks.width, |_| empty.width),
                height: contents.height.map_or(tracks.height, |_| empty.height),
            };
        }
        Some(Size {
            width: input
                .known_dimensions
                .width
                .or(inline.then_some(empty.width)),
            height: input
                .known_dimensions
                .height
                .or(block.then_some(empty.height)),
        })
    }

    /// The height of the highest row of a list box.
    fn row_height(&mut self, id: Id) -> Option<f32> {
        let mut highest: Option<f32> = None;
        let mut pending = self[id].children.clone();
        while let Some(row) = pending.pop() {
            // A group is a label and its options.
            if self[row].footing == Footing::Group {
                pending.extend_from_slice(&self[row].children);
                continue;
            }
            let input = LayoutInput {
                run_mode: taffy::RunMode::ComputeSize,
                axis: taffy::RequestedAxis::Vertical,
                available_space: Size::MAX_CONTENT,
                ..LayoutInput::HIDDEN
            };
            let height = self.compute_child_layout(row, input).size.height;
            highest = Some(highest.map_or(height, |highest| highest.max(height)));
        }
        highest
    }

    /// Whether all items of a flex box with one row stretch to its height,
    /// which they then do not add to.
    fn fills_with_items(&self, id: Id) -> bool {
        use taffy::style::AlignItemsKeyword as Align;
        let style = &self[id].style;
        style.display == Display::Flex
            && matches!(
                style.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
            && style.flex_wrap == FlexWrap::NoWrap
            && self[id].children.iter().all(|&child| {
                let item = &self[child].style;
                item.position.is_out_of_flow()
                    || item.size.height.is_auto()
                        && item.min_size.height.is_auto()
                        && matches!(
                            item.align_self.unwrap_or(style.align_items).keyword,
                            Align::Normal | Align::Stretch
                        )
            })
    }

    /// Whether a flex or grid item or an out-of-flow box has a height that `aspect-ratio` gives and its content
    /// makes larger.
    fn has_height_by_ratio(&self, id: Id) -> bool {
        let node = &self[id];
        let style = &node.style;
        style.size.height.is_auto()
            && style.min_size.height.is_auto()
            && !style.overflow.y.is_scroll_container()
            && node.limits.is_none_or(|limits| limits.height == NO_LIMITS)
            && !self.fills_with_items(id)
            && (style.position.is_out_of_flow()
                || node.parent.is_some_and(|parent| {
                    let parent = &self[parent];
                    matches!(parent.content, Content::Container)
                        && matches!(parent.style.display, Display::Flex | Display::Grid)
                }))
    }

    /// The height that `aspect-ratio` gives a container, which grows with what
    /// is in it unless it scrolls or has a `min-height` (CSS Sizing 4 § 4.3).
    /// Percentages in it are of the height before it grows.
    fn height_by_ratio(
        &mut self,
        id: Id,
        input: &LayoutInput,
        block: Option<&BlockContext<'_>>,
    ) -> Option<f32> {
        use taffy::{RequestedAxis, RunMode, SizingMode};

        let node = &self[id];
        let ratio = node.style.aspect_ratio.filter(|_| !node.without_ratio)?;
        if !matches!(node.content, Content::Container)
            || !node.style.size.height.is_auto()
                && !(input.parent_size.height.is_none()
                    && matches!(
                        node.style.size.height.expand(),
                        taffy::style::ExpandedDimension::Percent(_)
                    ))
            || input.run_mode == RunMode::ComputeSize && input.axis == RequestedAxis::Horizontal
        {
            return None;
        }
        // A block has the height from its own ratio already. In a flex or grid
        // box it can come from the box.
        let in_flow_of_block = node.parent.is_some_and(|parent| {
            let parent = &self[parent];
            matches!(parent.content, Content::Container | Content::Segment(_))
                && matches!(parent.style.display, Display::Block | Display::FlowRoot)
        });
        let given = input.known_dimensions.height;
        let given = given.filter(|_| !in_flow_of_block);
        if given.is_some() && !self.has_height_by_ratio(id) {
            return None;
        }
        let calcs = Rc::clone(&self.calcs);
        let resolve = |handle, basis| calcs.resolve(handle, basis);
        let style = node.style.clone();
        let padding = style
            .padding
            .resolve_or_zero(input.parent_size.width, resolve);
        let border = style
            .border
            .resolve_or_zero(input.parent_size.width, resolve);
        let edges = (padding + border).sum_axes();
        let outside = match style.box_sizing {
            taffy::BoxSizing::ContentBox => edges,
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let limit = |size: LengthPercentageAuto, basis: Option<f32>, outside: f32| -> Option<f32> {
            let size: Option<f32> = size.maybe_resolve(basis, resolve);
            size.map(|size| size + outside)
        };
        let clamp = |value: f32, min: Option<f32>, max: Option<f32>| {
            let value = max.map_or(value, |max| value.min(max));
            min.map_or(value, |min| value.max(min))
        };
        let width = input.known_dimensions.width.or_else(|| {
            let width = style
                .size
                .width
                .maybe_resolve(input.parent_size.width, resolve)
                .filter(|_| input.sizing_mode == SizingMode::InherentSize)?;
            let basis = input.parent_size.width;
            Some(clamp(
                width + outside.width,
                limit(style.min_size.width, basis, outside.width),
                limit(style.max_size.width, basis, outside.width),
            ))
        })?;
        let basis = input.parent_size.height;
        let max = limit(style.max_size.height, basis, outside.height);
        let height = clamp(
            taffy::in_64ths((width - outside.width).max(0.0) / ratio) + outside.height,
            limit(style.min_size.height, basis, outside.height),
            max,
        )
        .max(edges.height);
        // One that stretches or shrinks has another height than that by its ratio.
        if given.is_some_and(|given| (given - height).abs() > 1.0 / 32.0) {
            return None;
        }
        if style.overflow.y.is_scroll_container()
            || !style.size.height.is_auto()
            || !style.min_size.height.is_auto()
            || self[id].limits.is_some_and(|limits| limits.height.min)
            || self.fills_with_items(id)
        {
            return Some(height);
        }
        self[id].without_ratio = true;
        self[id].percentage_height = Some(height);
        // The lines that count are for the layout after this.
        let lines = self.clamp;
        let question = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Vertical,
            known_dimensions: Size {
                width: Some(width),
                height: None,
            },
            ..*input
        };
        let mut block = block.map(|block| BlockContext::again(&block.place()));
        // Nothing gets its place here, whatever it is asked.
        let placing = std::mem::replace(&mut self.placing, false);
        let content = if let Some(count) = self[id].clamps {
            let content = self.compute_clamped(id, question, block.as_mut(), count);
            self.clamp = Some(Clamp::new(self.lines_of(id, count)));
            content
        } else {
            let content = self.compute_uncached(id, question, block.as_mut());
            self.clamp = lines;
            content
        };
        self.placing = placing;
        self[id].without_ratio = false;
        let grown = height.max(clamp(content.size.height, None, max));
        self[id].percentage_height = (grown != height).then_some(height);
        Some(grown)
    }

    /// The `fit-content` width of a container whose parent leaves the width
    /// open and has only so much space. Taffy lays the contents out in that
    /// space instead, which gives the width of the widest line, or of content
    /// that did not shrink.
    fn fit_content_width(&mut self, id: Id, input: &LayoutInput) -> Option<f32> {
        use taffy::{AvailableSpace, RequestedAxis, RunMode, SizingMode};

        let node = &self[id];
        let fits = match &node.content {
            Content::Container => true,
            Content::Control(control) => control.wraps_to_fit(),
            _ => false,
        };
        if input.known_dimensions.width.is_some() || !fits || node.kind == FragmentKind::Viewport {
            return None;
        }
        let size = node.style.size.width;
        let keyword = if size == Dimension::min_content() {
            Some(AvailableSpace::MinContent)
        } else if size == Dimension::max_content() {
            Some(AvailableSpace::MaxContent)
        } else {
            None
        };
        let mut measure = |width| {
            let question = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                available_space: Size {
                    width,
                    ..input.available_space
                },
                ..*input
            };
            self.compute(id, question, None).size.width
        };
        let definite = matches!(input.available_space.width, AvailableSpace::Definite(_));
        let inherent = input.sizing_mode == SizingMode::InherentSize;
        if let Some(space) = keyword {
            return (input.available_space.width != space && (inherent || definite))
                .then(|| measure(space));
        }
        if inherent && !size.is_auto() && size != Dimension::fit_content() {
            return None;
        }
        let AvailableSpace::Definite(available) = input.available_space.width else {
            return None;
        };
        let max = measure(AvailableSpace::MaxContent);
        if max <= available {
            return Some(max);
        }
        Some(measure(AvailableSpace::MinContent).max(available).min(max))
    }
}

impl CacheTree for BoxTree<'_> {
    fn cache_get(&self, id: Id, input: &LayoutInput) -> Option<LayoutOutput> {
        let answer = self[id]
            .cache
            .get(input, None, self[id].subgrid.as_ref(), None)?;
        Some(answer.output.clone())
    }
    fn cache_store(&mut self, id: Id, input: &LayoutInput, output: LayoutOutput) {
        let question = Question {
            input: *input,
            in_block: None,
            lines: None,
            subgrid: self[id].subgrid.clone(),
        };
        let answer = Answer {
            question: Rc::new(question),
            output,
            floats: None,
            used: None,
            pass: self.pass,
        };
        let measures = self.measuring || !self.placing;
        self[id].cache.store(answer, measures);
    }
    fn cache_clear(&mut self, id: Id) {
        self[id].cache.clear();
    }
}

impl LayoutContainingBlock for BoxTree<'_> {
    type OofItemStyle<'a>
        = &'a CssStyle
    where
        Self: 'a;

    fn get_oof_item_style(&self, id: Id) -> &CssStyle {
        &self[id].style
    }
    fn passes(&self, id: Id, containing_block: Id) -> bool {
        self[id].in_top_layer && self[containing_block].kind != FragmentKind::Viewport
    }
    fn clear_hoisted_children(&mut self, id: Id) {
        for child in std::mem::take(&mut self[id].hoisted) {
            if self.boxes.get(child).is_some() && self[child].containing == Some(id) {
                self[child].containing = None;
            }
        }
    }
    fn add_hoisted_children(&mut self, id: Id, children: &[Id]) {
        for &child in children {
            self[child].containing = Some(id);
            if self[child].containing_inline.is_some() {
                self[child].containing_inline = None;
            }
        }
        self[id].hoisted.extend_from_slice(children);
    }
    /// Absolute boxes with no positioned box around them reach into what the
    /// root scrolls, but fixed ones do not: an overlay as large as the window
    /// must not make the page scroll.
    fn adds_overflow(&self, id: Id, candidate: &taffy::OofCandidate) -> bool {
        self[id].kind != FragmentKind::Viewport || candidate.position != Position::Fixed
    }
    fn top_layer_place(&self, id: Id) -> Option<u32> {
        self.top_layer_place(id)
    }
    fn place_by_anchors(
        &mut self,
        id: Id,
        candidate: &taffy::OofCandidate,
        is_late: bool,
        area: taffy::OofPositioningArea,
        direction: taffy::Direction,
        overflow: taffy::Point<Overflow>,
    ) -> Option<taffy::AnchoredPlace> {
        self.place_anchored(id, candidate, is_late, area, direction, overflow)
    }
    fn leave_place(&mut self, id: Id) {
        self.leave_place(id);
    }
    fn get_detailed_layout_info(&self, id: Id) -> &DetailedLayoutInfo<Atom> {
        &self[id].details
    }
}

impl LayoutBlockContainer for BoxTree<'_> {
    type BlockContainerStyle<'a>
        = Container<'a>
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a CssStyle
    where
        Self: 'a;

    fn get_block_container_style(&self, id: Id) -> Container<'_> {
        self.get_core_container_style(id)
    }
    fn get_block_child_style(&self, id: Id) -> &CssStyle {
        &self[id].style
    }
    fn last_block_child_with_height(&self, _: Id) -> Option<(Id, Option<f32>)> {
        let clamp = self.clamp.as_ref()?;
        Some((clamp.end?, clamp.end_height()))
    }
    fn note_group_height(&mut self, _: Id, height: f32) {
        if let Some(clamp) = &mut self.clamp {
            clamp.note_height(height);
        }
    }
    fn only_line(&self, id: Id) -> Option<Id> {
        let node = &self[id];
        let &[line] = &*node.children else {
            return None;
        };
        let inline = &self[line];
        let is_plain = self.clamp.is_none()
            && matches!(&inline.content, Content::Inline(text) if text.has_only_text())
            && matches!(node.content, Content::Container)
            && matches!(node.style.display, Display::Block | Display::FlowRoot)
            && node.rare.as_ref().is_none_or(|rare| {
                rare.stack.is_none()
                    && rare.gutter == Default::default()
                    && rare.percentage_height.is_none()
                    && rare.limits.is_none()
                    && rare.clamps.is_none()
            })
            && inline.limits.is_none()
            && inline.style.margin == Rect::zero();
        is_plain.then_some(line)
    }
    fn grows_with_floats(&self, id: Id) -> bool {
        self[id].clamps.is_none()
    }
    fn compute_block_child_layout(
        &mut self,
        id: Id,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        self.compute(id, input, block)
    }
    fn lets_out_floats(&self, id: Id) -> bool {
        match (&self[id].content, self[id].parent) {
            (Content::Segment(_), Some(parent)) => {
                let stack = &self[parent].stack;
                stack.as_ref().is_some_and(|stack| stack.floats)
            }
            _ => self[id].escapes.floats,
        }
    }
    fn is_group(&self, id: Id) -> bool {
        self.is_segment(id)
    }
    fn fits_content(&self, id: Id) -> bool {
        self[id].footing == Footing::Button
    }
    fn float_shape(
        &self,
        id: Id,
        size: Size<f32>,
        margin: Rect<f32>,
        width: f32,
    ) -> Option<Rc<FloatShape>> {
        let node = &self[id];
        let css = node.css.as_ref().filter(|css| has_shape(css))?;
        let resolve = |calc, basis| self.calcs.resolve(calc, basis);
        float_shape(
            css,
            &FloatBox {
                size,
                margin,
                border: node.style.border.resolve_or_zero(Some(width), resolve),
                padding: node.style.padding.resolve_or_zero(Some(width), resolve),
                around: width,
            },
        )
    }
}

impl LayoutFlexboxContainer for BoxTree<'_> {
    type FlexboxContainerStyle<'a>
        = Container<'a>
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a CssStyle
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, id: Id) -> Container<'_> {
        self.get_core_container_style(id)
    }
    fn get_flexbox_child_style(&self, id: Id) -> &CssStyle {
        &self[id].style
    }
    fn fits_flex_items(&self, id: Id) -> bool {
        use crate::css::stylo::DisplayInside;
        let css = self[id].css.as_ref();
        css.is_some_and(|css| css.get_display().inside() == DisplayInside::WebkitBox)
    }
}

impl LayoutGridContainer for BoxTree<'_> {
    type GridContainerStyle<'a>
        = Container<'a>
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a CssStyle
    where
        Self: 'a;

    fn get_grid_container_style(&self, id: Id) -> Container<'_> {
        self.get_core_container_style(id)
    }
    fn get_grid_child_style(&self, id: Id) -> &CssStyle {
        &self[id].style
    }
    fn set_detailed_grid_info(&mut self, id: Id, info: taffy::DetailedGridInfo<Atom>) {
        self[id].details = DetailedLayoutInfo::Grid(Box::new(info));
    }
    fn subgrid_template(&self, id: Id) -> Option<&taffy::SubgridTemplate<Atom>> {
        let node = &self[id];
        let template = node.style.subgrid.as_deref()?;
        matches!(node.content, Content::Container).then_some(template)
    }
    fn subgrid(&self, id: Id) -> Option<Rc<Subgrid>> {
        let node = &self[id];
        let subgrid = node.subgrid.as_ref()?;
        // The box can have come from a grid into something else.
        let around = &self[node.parent?];
        (around.style.display == Display::Grid && matches!(around.content, Content::Container))
            .then(|| Rc::clone(subgrid))
    }
    fn set_subgrid(&mut self, id: Id, subgrid: Rc<Subgrid>) {
        self[id].subgrid = Some(subgrid);
    }
    fn measure_baseline(&mut self, id: Id, input: LayoutInput) -> LayoutOutput {
        // The grid that places the box can keep its layout, so this one is not
        // the last, and `settle` puts that back.
        let placing = std::mem::replace(&mut self.placing, false);
        let output = self.compute(id, input, None);
        self.placing = placing;
        output
    }
}

/// Whether an out-of-flow box is as tall as its content. Taffy lays it out at
/// that height as if it were definite.
fn fits_content_height(style: &CssStyle) -> bool {
    use taffy::style::{AlignItemsKeyword as Align, ExpandedDimension as Expanded};
    let stretches = || {
        !style.inset.top.is_auto()
            && !style.inset.bottom.is_auto()
            && style
                .align_self
                .is_none_or(|align| matches!(align.keyword, Align::Normal | Align::Stretch))
    };
    style.position.is_out_of_flow()
        && style.aspect_ratio.is_none()
        && match style.size.height.expand() {
            Expanded::Auto => !stretches(),
            _ => style.size.height.is_sizing_keyword() && !style.size.height.is_stretch(),
        }
}
