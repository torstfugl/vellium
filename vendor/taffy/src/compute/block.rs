//! Computes the CSS block layout algorithm in the case that the block container being laid out contains only block-level boxes
use crate::geometry::{FloatInsets, Line, Point, Rect, Size};
use crate::style::{
    AlignContent, AlignContentKeyword, AlignItems, AlignItemsKeyword, AlignSelf, AlignmentSafety, AvailableSpace,
    CoreStyle, LengthPercentage, LengthPercentageAuto, Overflow, Position,
};
use crate::style_helpers::{TaffyMaxContent, TaffyZero};
use crate::tree::{
    AxisStaticPosition, LayoutPartialTree, LayoutPartialTreeExt, NodeId, OofCandidate, OofCandidates,
    OofPositioningArea,
};
use crate::tree::{Baselines, CollapsibleMarginSet, Layout, LayoutInput, LayoutOutput, RunMode, SizingMode};
use crate::util::MaybeMath;
use crate::util::debug::debug_log;
use crate::util::sys::f32_max;
use crate::util::{MaybeResolve, ResolveOrZero};
use crate::{
    BlockContainerStyle, BlockItemStyle, BoxGenerationMode, BoxSizing, Contain, Dimension, Direction,
    LayoutBlockContainer, RequestedAxis, TextAlign,
};

use super::float::{
    BfcSlot, FIT_TOLERANCE, FloatContext, FloatIntrinsicWidthCalculator, FloatMark, FloatRecord, FloatsAround, Group,
    LineSlot, Strut,
};
use super::float_shape::FloatShape;
use crate::{Clear, Float, FloatDirection};
use ::alloc::rc::Rc;

/// Compute the block-axis offset that `align-content` applies to the in-flow content of a block
/// container, given the free space between the container's content box and its content.
///
/// The entire stack of in-flow content is treated as a single alignment subject, so the
/// distribution keywords (`space-*`, `stretch`) invoke their single-subject fallbacks. This is
/// used both by block layout and by inline formatting contexts (line boxes) which are laid out
/// externally to Taffy.
pub fn compute_block_align_content_offset(align_content: AlignContent, free_space: f32) -> f32 {
    let keyword = apply_alignment_fallback(free_space, 1, align_content);
    compute_alignment_offset(free_space, 1, 0.0, keyword, false, true)
}

/// The root of a Block Formatting Context
#[derive(Default)]
pub struct BlockFormattingContext {}

impl BlockFormattingContext {
    /// Create a new `BlockFormattingContext` with the specified width constraint
    pub fn new() -> Self {
        Default::default()
    }

    /// Create an initial `BlockContext` for this `BlockFormattingContext`
    pub fn root_block_context(&mut self) -> BlockContext<'_> {
        let mut context = BlockContext::again(&BlockPlace::default());
        context.is_root = true;
        context
    }
}

/// What a block had around it, to lay it out again without the blocks around it.
/// See [`BlockContext::place`].
#[derive(Debug, Clone, Default)]
pub struct BlockPlace {
    /// The floats that end below `from`
    around: Option<Rc<FloatsAround>>,
    /// A place in the block, not below its top
    from: f32,
    /// How far down floats reach that are not among them
    above: Option<f32>,
    /// The place in the block around it, if it only groups others
    group: Option<Group>,
}

/// Vellium: the block around one that is being laid out, and the place of that one in it
struct Outer<'a> {
    /// Its floats
    floats: &'a FloatContext,
    /// The top left corner
    at: Point<f32>,
    /// See [`BlockContext::adjoining_floats`]
    adjoining: [bool; 2],
    /// See [`BlockContext::strut`]
    strut: Strut,
    /// Whether the block has floats in it
    has_floats: bool,
}

impl Outer<'_> {
    /// See [`FloatContext::around_block`]
    fn around(&self, from: f32) -> (Option<Rc<FloatsAround>>, f32) {
        self.floats.around_block(self.at, from, self.adjoining, self.strut, self.has_floats)
    }
}

/// Context for each individual Block within a Block Formatting Context
///
/// Vellium: each block has its own, with the floats around it in its space, and gives the block
/// around it a [`FloatRecord`] when it is done.
pub struct BlockContext<'bfc> {
    /// The block around it, if that is being laid out
    outer: Option<Outer<'bfc>>,
    /// The floats around and in the block
    floats: FloatContext,
    /// What the block had from the floats around it and its own floats, once it is laid out
    record: Option<Option<Rc<FloatRecord>>>,
    /// The width of the border box
    width: f32,
    /// The x-insets of the content box
    content_box_insets: FloatInsets,
    /// Whether the node is the root of the Block Formatting Context is belongs to.
    is_root: bool,
    /// Whether a float has been placed (on each side) whose position adjoins the current
    /// margin-collapse strut of this block (i.e. whose final position can still be moved by
    /// margins that collapse into that strut). Such floats force clearance on cleared elements
    /// whose margins adjoin the same strut.
    adjoining_floats: [bool; 2],
    /// The value of `adjoining_floats` frozen at the first point at which in-flow content was
    /// committed within this block (resolving the position of the block's top margin strut).
    /// `None` if no in-flow content has been committed yet.
    top_adjoining_floats: Option<[bool; 2]>,
    /// The margins above the block that its place includes. Those of its first children collapse
    /// with them if they do with its own.
    strut: Strut,
}

impl BlockContext<'_> {
    /// Returns whether this block is the root block of it's Block Formatting Context
    pub fn is_bfc_root(&self) -> bool {
        self.is_root
    }

    /// Set the width of the border box
    pub fn set_width(&mut self, width: f32) {
        self.width = width;
    }

    /// Set the x-axis content-box insets of the `BlockContext`. These are the difference between the border-box
    /// and the content-box of the box (padding + border + scrollbar_gutter).
    pub fn apply_content_box_inset(&mut self, content_box_x_insets: FloatInsets) {
        self.content_box_insets = content_box_x_insets;
    }
}

impl<'bfc> BlockContext<'bfc> {
    /// The context of a block with these floats around it
    fn with_floats(
        outer: Option<Outer<'bfc>>,
        around: Option<Rc<FloatsAround>>,
        from: f32,
        above: f32,
        adjoining_floats: [bool; 2],
        strut: Strut,
        group: Option<Group>,
    ) -> Self {
        BlockContext {
            outer,
            floats: FloatContext::new(around, from, above, group),
            record: None,
            width: 0.0,
            content_box_insets: FloatInsets::ZERO,
            is_root: false,
            adjoining_floats,
            top_adjoining_floats: None,
            strut,
        }
    }

    /// The context of a block that is laid out by itself, where it was before
    pub fn again(place: &BlockPlace) -> Self {
        let BlockPlace { around, from, above, group } = place;
        let (adjoining, strut) = around.as_ref().map_or(([false; 2], Strut::NONE), |around| around.top());
        Self::with_floats(None, around.clone(), *from, above.unwrap_or(f32::NEG_INFINITY), adjoining, strut, *group)
    }

    /// The place of the block, for [`Self::again`]
    pub fn place(&self) -> BlockPlace {
        let (around, from, above) = self.floats.around();
        let above = (above != f32::NEG_INFINITY).then_some(above);
        BlockPlace { around: around.clone(), from, above, group: self.floats.group() }
    }

    /// The context of a child at a place in this block, below or in the margins of `strut`
    fn sub_context(&self, at: Point<f32>, strut: Strut, has_floats: bool, is_group: bool) -> BlockContext<'_> {
        // Floats adjoining the parent's current strut also adjoin this block's top strut
        // (if this block's top margin collapses with its first child's, which is checked separately)
        let adjoining = self.adjoining_floats;
        let (around, above) = self.floats.around_block(at, 0.0, adjoining, strut, has_floats);
        let outer = Outer { floats: &self.floats, at, adjoining, strut, has_floats };
        let group = is_group.then(|| self.floats.group_at(at.y));
        BlockContext::with_floats(Some(outer), around, 0.0, above, adjoining, strut, group)
    }

    /// Whether the layout of the block that made this record is right here as well. If so, it
    /// counts as the one of this context.
    pub fn reuse(&mut self, record: &Option<Rc<FloatRecord>>) -> bool {
        let holds = match record {
            None => self.floats.around().0.is_none() && self.floats.around().2 <= 0.0,
            Some(floats) => {
                let (around, from, above) = self.floats.around();
                let group = self.floats.group();
                match &self.outer {
                    _ if floats.starts_at(from) => floats.holds_for(around, above, &group),
                    Some(outer) => {
                        let from = floats.start();
                        let (around, above) = outer.around(from);
                        floats.holds_for(&around, above, &group)
                    }
                    None => false,
                }
            }
        };
        if holds {
            self.record = Some(record.clone());
        }
        holds
    }

    /// Begins the layout of the block again
    pub fn restart(&mut self) {
        let (around, from, above) = self.floats.around();
        self.floats = FloatContext::new(around.clone(), from, above, self.floats.group());
        self.record = None;
        self.top_adjoining_floats = None;
        if let Some(outer) = &self.outer {
            self.adjoining_floats = outer.adjoining;
        }
    }

    /// Whether something in the block went above floats that it did not know of
    pub fn missed_floats(&self) -> bool {
        self.floats.missed().is_some()
    }

    /// Begins the layout of the block again with the floats that it missed. Returns whether it
    /// missed any that the block around it knows of.
    pub fn restart_with_missed(&mut self) -> bool {
        let (Some(from), Some(outer)) = (self.floats.missed(), &self.outer) else {
            return false;
        };
        let (around, above) = outer.around(from);
        self.floats = FloatContext::new(around, from, above, self.floats.group());
        self.restart();
        true
    }

    /// Ends the layout of the block. The record is what else than its input its layout depends on,
    /// and the floats in it.
    pub fn finish(&mut self) -> Option<Rc<FloatRecord>> {
        if self.record.is_none() {
            self.record = Some(self.floats.record(self.top_adjoining_floats()));
        }
        self.record.clone().flatten()
    }

    /// Whether the float context contains any floats
    #[inline(always)]
    pub fn has_floats(&self) -> bool {
        !self.floats.is_empty()
    }

    /// Whether the float context contains any floats that extend to or below min_y
    #[inline(always)]
    pub fn has_active_floats(&mut self, min_y: f32) -> bool {
        self.floats.has_active_floats(min_y)
    }

    /// The left and right edge of the content box
    fn edges(&self) -> [f32; 2] {
        [self.content_box_insets.left, self.width - self.content_box_insets.right]
    }

    /// Position a floated box within the content box
    pub fn place_floated_box(
        &mut self,
        floated_box: Size<f32>,
        min_y: f32,
        direction: FloatDirection,
        clear: Clear,
        adjoins_unresolved_strut: bool,
        shape: Option<Rc<FloatShape>>,
    ) -> Point<f32> {
        if adjoins_unresolved_strut {
            self.adjoining_floats[direction as usize] = true;
        }
        let edges = self.edges();
        self.floats.place(floated_box, min_y, edges, direction, clear, shape)
    }

    /// Whether a float with this `clear` can start at `y`, for all floats before it
    pub fn lets_float_start_at(&mut self, y: f32, clear: Clear) -> bool {
        self.floats.lets_float_start_at(y, clear)
    }

    /// Search a space for a line of the given height
    pub fn find_line_slot(&mut self, y: f32, height: f32) -> LineSlot {
        let edges = self.edges();
        self.floats.find_line_slot(y, height, edges)
    }

    /// The width for a line of the given height without the floats since `mark`
    pub fn width_before(&self, mark: &FloatMark, y: f32, height: f32) -> f32 {
        self.floats.width_before(mark, y, height, self.edges())
    }

    /// Notes that a part of the block goes by the floats beside it
    pub fn note_extent(&mut self, top: f32, bottom: f32) {
        self.floats.ask(top, bottom);
    }

    /// Where to go back to with [`Self::undo_floats`]
    pub fn mark_floats(&self) -> FloatMark {
        self.floats.mark()
    }

    /// Takes out the floats placed since `mark`
    pub fn undo_floats(&mut self, mark: &FloatMark) {
        self.floats.undo(mark);
    }

    /// Search for a space suitable for laying out a box that establishes an independent
    /// formatting context (whose border box must not overlap floats)
    pub fn find_bfc_slot(
        &mut self,
        min_y: f32,
        min_height: f32,
        margins: FloatInsets,
        direction: Direction,
        clear: Clear,
    ) -> BfcSlot {
        self.floats.find_bfc_slot(min_y, min_height, self.width, self.content_box_insets, margins, direction, clear)
    }

    /// Get the bottom of lowest relevant float for the specific clear property
    pub fn cleared_threshold(&mut self, clear: Clear) -> Option<f32> {
        self.floats.cleared_threshold(clear)
    }

    /// See [`FloatContext::reaches_past`]
    fn reaches_past(&mut self, clear: Clear, margin: f32) -> bool {
        self.floats.reaches_past(clear, margin)
    }

    /// Whether a float that is adjoining the current margin-collapse strut has been placed
    /// on the side(s) relevant to the passed clear property
    pub fn has_adjoining_float(&self, clear: Clear) -> bool {
        match clear {
            Clear::Left => self.adjoining_floats[0],
            Clear::Right => self.adjoining_floats[1],
            Clear::Both => self.adjoining_floats[0] || self.adjoining_floats[1],
            Clear::None => false,
        }
    }

    /// Record that in-flow content has been committed within this block, resolving the position of
    /// the current margin-collapse strut. Floats placed before this point no longer adjoin the
    /// current strut. The flags for the block's top strut are frozen at the first commit.
    fn commit_strut(&mut self) {
        if self.top_adjoining_floats.is_none() {
            self.top_adjoining_floats = Some(self.adjoining_floats);
        }
        self.adjoining_floats = [false, false];
        self.strut = Strut::NONE;
    }

    /// The adjoining float flags for this block's top margin strut: floats placed while the
    /// position of the block's top strut was still unresolved
    fn top_adjoining_floats(&self) -> [bool; 2] {
        self.top_adjoining_floats.unwrap_or(self.adjoining_floats)
    }

    /// Adds a child of some height that is laid out, with its floats. `margins_escape` says that the
    /// margins at its top move this block.
    fn adopt(&mut self, child: &Option<Rc<FloatRecord>>, at: Point<f32>, height: f32, margins_escape: bool) {
        if let (Some(child), true) = (child, margins_escape) {
            // Floats placed while the position of the child's top margin strut was unresolved
            // also adjoin this block's current strut
            let adjoining = child.adjoining();
            self.adjoining_floats[0] |= adjoining[0];
            self.adjoining_floats[1] |= adjoining[1];
        }
        self.floats.adopt(child, at, height);
    }

    /// Returns the height that descendent floats consume
    pub fn floated_content_height_contribution(&self) -> f32 {
        self.floats.end_inside()
    }
}

use super::common::alignment::{apply_alignment_fallback, child_first_baseline, compute_alignment_offset};
#[cfg(feature = "content_size")]
use super::common::scrollable_overflow::{
    ScrollableOverflowContainer, compute_scrollable_overflow_contribution, finalize_scrollable_overflow,
};
use super::common::sizing_keyword::{SizingKeywordResolution, resolve_sizing_keyword};

/// Per-child data that is accumulated and modified over the course of the layout algorithm
struct BlockItem {
    /// The identifier for the associated node
    node_id: NodeId,

    /// The "source order" of the item. This is the index of the item within the children iterator,
    /// and controls the order in which the nodes are placed
    order: u32,

    /// Items that are tables don't have stretch sizing applied to them
    is_table: bool,

    /// Compressible replaced items resolve an auto width to their intrinsic size rather than
    /// being stretch-sized <https://www.w3.org/TR/CSS22/visudet.html#block-replaced-width>
    is_compressible_replaced: bool,

    /// For compressible replaced items, the cap on their min-content contribution from a
    /// percentage `width` or `max-width` resolved against zero
    /// <https://drafts.csswg.org/css-sizing-3/#replaced-percentage-min-contribution>
    min_content_width_cap: Option<f32>,

    /// Whether the child is a non-independent block or inline node
    is_in_same_bfc: bool,

    /// The `float` style of the node
    float: Float,
    /// The `clear` style of the node
    clear: Clear,

    /// The size style of this item. Used to detect and resolve sizing keywords
    /// (`min-content`, `max-content`, `fit-content`, `fit-content(...)`, and `stretch`).
    /// In the height (block) axis only `stretch` requires resolution: the intrinsic sizing
    /// keywords are all equal to the content size, which is what an auto height already
    /// resolves to.
    size_style: Size<Dimension>,

    /// The base size of this item
    size: Size<Option<f32>>,
    /// The minimum allowable size of this item
    min_size: Size<Option<f32>>,
    /// The maximum allowable size of this item
    max_size: Size<Option<f32>>,

    /// The overflow style of the item
    overflow: Point<Overflow>,
    /// The contain style of the item
    contain: Contain,
    /// The width of the item's scrollbars (if it has scrollbars)
    scrollbar_width: f32,

    /// The position style of the item
    position: Position,
    /// The `direction` style of the item (used to resolve `self-start`/`self-end`)
    direction: Direction,
    /// The `align-self` style of the item (used to derive the static position of out-of-flow items)
    align_self: Option<AlignSelf>,
    /// The `justify-self` style of the item (used to align in-flow items and to derive the static position of
    /// out-of-flow items)
    justify_self: Option<AlignSelf>,
    /// The final offset of this item
    inset: Rect<LengthPercentageAuto>,
    /// The margin of this item
    margin: Rect<LengthPercentageAuto>,
    /// The margin of this item
    padding: Rect<f32>,
    /// The margin of this item
    border: Rect<f32>,
    /// The sum of padding and border for this item
    padding_border_sum: Size<f32>,

    /// The computed border box size of this item
    computed_size: Size<f32>,
    /// The computed "static position" of this item. The static position is the position
    /// taking into account padding, border, margins, and scrollbar_gutters but not inset
    static_position: Point<f32>,
    /// Whether margins can be collapsed through this item
    can_be_collapsed_through: bool,

    /// Pending layout for in-flow non-floated items. Held back from `set_unrounded_layout` so the
    /// post-loop `align-content` pass in `compute_inner` can shift `location.y` before commit.
    final_layout: Option<Layout>,

    /// Out-of-flow candidates bubbled out of this (in-flow) item's subtree. Anchors are relative
    /// to the item's border box until they are translated at merge time.
    oof_candidates: OofCandidates,
}

/// Vellium: most boxes have one in-flow child, often their text.
type BlockItems = smallvec::SmallVec<[BlockItem; 1]>;

/// Computes the layout of [`LayoutPartialTree`] according to the block layout algorithm
pub fn compute_block_layout(
    tree: &mut impl LayoutBlockContainer,
    node_id: NodeId,
    inputs: LayoutInput,
    block_ctx: Option<&mut BlockContext<'_>>,
) -> LayoutOutput {
    if block_ctx.is_none() {
        if let Some(output) = compute_around_line(tree, node_id, inputs) {
            #[cfg(debug_assertions)]
            debug_assert_eq!(output, compute_any_block(tree, node_id, inputs, None), "a block around its text");
            return output;
        }
    }
    compute_any_block(tree, node_id, inputs, block_ctx)
}

/// Vellium: the layout of a block with a context of its own and nothing in it but its text, as
/// [`compute_any_block`] has it. Cells, flex items and the like are mostly that.
fn compute_around_line<Tree: LayoutBlockContainer>(
    tree: &mut Tree,
    node_id: NodeId,
    inputs: LayoutInput,
) -> Option<LayoutOutput> {
    let line = tree.only_line(node_id)?;
    let LayoutInput { parent_size, available_space, run_mode, sizing_mode, axis, .. } = inputs;
    if inputs.vertical_margins_are_collapsible != Line::FALSE || run_mode == RunMode::PerformHiddenLayout {
        return None;
    }
    let style = tree.get_block_container_style(node_id);
    let overflow = style.overflow();
    let contain = style.contain();
    if overflow.x.is_scroll_container()
        || overflow.y.is_scroll_container()
        || contain.establishes_independent_formatting_context()
        || style.aspect_ratio().is_some()
        || style.align_content().keyword != AlignContentKeyword::Normal
    {
        return None;
    }
    let direction = style.direction();
    let text_align = style.text_align();
    let raw_margin = style.margin();
    let raw_padding = style.padding();
    let raw_border = style.border();
    let edges = |tree: &Tree, width: Option<f32>| {
        (
            raw_padding.resolve_or_zero(width, |val, basis| tree.calc(val, basis)),
            raw_border.resolve_or_zero(width, |val, basis| tree.calc(val, basis)),
        )
    };
    let (padding, border) = edges(tree, parent_size.width);
    let edge_sizes = (padding + border).sum_axes();
    let adjustment = if style.box_sizing() == BoxSizing::ContentBox { edge_sizes } else { Size::ZERO };
    let resolve = |size: Size<Option<f32>>| size.maybe_add(adjustment);
    let size = resolve(style.size().maybe_resolve(parent_size, |val, basis| tree.calc(val, basis)));
    let min_size = resolve(style.min_size().maybe_resolve(parent_size, |val, basis| tree.calc(val, basis)));
    let max_size = resolve(style.max_size().maybe_resolve(parent_size, |val, basis| tree.calc(val, basis)));
    drop(style);

    let inherent = sizing_mode == SizingMode::InherentSize;
    let fixed = min_size.zip_map(max_size, |min, max| match (min, max) {
        (Some(min), Some(max)) if max <= min => Some(min),
        _ => None,
    });
    let asked = if inherent { size.maybe_clamp(min_size, max_size) } else { Size::NONE };
    let known = inputs.known_dimensions.or(fixed).or(asked).maybe_max(edge_sizes);
    let measures = run_mode == RunMode::ComputeSize;
    if measures {
        match (known.width, known.height) {
            (Some(width), Some(height)) => return Some(LayoutOutput::from_outer_size(Size { width, height })),
            (Some(width), None) if axis == RequestedAxis::Horizontal => {
                return Some(LayoutOutput::from_outer_size(Size { width, height: 0.0 }));
            }
            _ => {}
        }
    }
    let width = known.width.unwrap_or_else(|| {
        let available = Size {
            width: available_space.width.maybe_sub(edge_sizes.width),
            height: AvailableSpace::MinContent,
        };
        let horizontal = crate::AbsoluteAxis::Horizontal;
        let none = Size::NONE;
        let width =
            tree.measure_child_size(line, none, none, available, SizingMode::InherentSize, horizontal, Line::TRUE);
        (width.max(0.0) + edge_sizes.width)
            .maybe_clamp(min_size.width, max_size.width)
            .maybe_max(Some(edge_sizes.width))
    });
    if measures {
        if let Some(height) = known.height {
            return Some(LayoutOutput::from_outer_size(Size { width, height }));
        }
        if axis == RequestedAxis::Horizontal {
            return Some(LayoutOutput::from_outer_size(Size { width, height: 0.0 }));
        }
    }

    let (padding, border) = edges(tree, Some(parent_size.width.unwrap_or(width)));
    let inset = padding + border;
    let inner_width = (width - inset.horizontal_axis_sum()).max(0.0);
    let percentage_height = known
        .height
        .filter(|_| inputs.known_dimensions_are_definite.height)
        .or(if inherent { size.height.maybe_max(min_size.height) } else { None })
        .maybe_sub(inset.vertical_axis_sum());
    let mut content = tree.compute_child_layout(
        line,
        LayoutInput {
            run_mode,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size { width: Some(inner_width), height: None },
            known_dimensions_are_definite: Size { width: true, height: true },
            parent_size: Size { width: Some(inner_width), height: percentage_height },
            available_space: Size {
                width: AvailableSpace::Definite(inner_width),
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::TRUE,
        },
    );
    if content.margins_can_collapse_through || !content.oof_candidates.is_empty() {
        return None;
    }
    let mut location = Point {
        x: match direction {
            Direction::Ltr => inset.left,
            Direction::Rtl => width - inset.right - content.size.width,
        },
        y: inset.top,
    };
    let free = (inner_width - content.size.width).max(0.0);
    match (text_align, direction) {
        (TextAlign::LegacyLeft, Direction::Rtl) => location.x -= free,
        (TextAlign::LegacyRight, Direction::Ltr) => location.x += free,
        (TextAlign::LegacyCenter, Direction::Ltr) => location.x += free / 2.0,
        (TextAlign::LegacyCenter, Direction::Rtl) => location.x -= free / 2.0,
        _ => {}
    }
    let content_height = f32_max(0.0, location.y + content.size.height + inset.bottom);
    let height = known
        .height
        .unwrap_or(content_height.maybe_clamp(min_size.height, max_size.height))
        .maybe_max(Some(edge_sizes.height));
    let size = Size { width, height };
    let margin = |side: LengthPercentageAuto| {
        CollapsibleMarginSet::from_margin(side.resolve_or_zero(parent_size.width, |val, basis| tree.calc(val, basis)))
    };
    let mut output = LayoutOutput {
        baselines: Baselines::from_first(content.baselines.first.map(|baseline| location.y + baseline)),
        top_margin: margin(raw_margin.top),
        bottom_margin: margin(raw_margin.bottom),
        ..LayoutOutput::from_outer_size(size)
    };
    if measures {
        return Some(output);
    }
    let overflow = content.scrollable_overflow_rect;
    content.oof_candidates = OofCandidates::NONE;
    let layout = Layout { size: content.size, scrollable_overflow_rect: overflow, location, ..Layout::with_order(0) };
    tree.set_unrounded_layout(line, &layout);
    let around = ScrollableOverflowContainer {
        parent_is_scroll_container: false,
        parent_size: Size { width: inner_width + padding.horizontal_axis_sum(), height: 0.0 },
        reversed: Point { x: direction.is_rtl(), y: false },
        padding,
    };
    let at = Point { x: location.x - inset.left + padding.left, y: location.y - border.top };
    let visible = Point { x: Overflow::Visible, y: Overflow::Visible };
    let mut reach = Rect::ZERO.union(compute_scrollable_overflow_contribution(
        at,
        content.size,
        overflow.rect(),
        Rect::ZERO,
        visible,
        Contain::NONE,
        &around,
        Rect::ZERO,
    ));
    let inside = size - border.sum_axes();
    if direction.is_rtl() {
        reach = reach.union(Rect { right: inside.width.max(0.0), ..Rect::ZERO });
    }
    output.scrollable_overflow_rect =
        finalize_scrollable_overflow(reach, inside, Point { x: direction.is_rtl(), y: false }, false);
    output.oof_positioning_area =
        Some(OofPositioningArea { size: inside, offset: Point { x: border.left, y: border.top } });
    Some(output)
}

fn compute_any_block(
    tree: &mut impl LayoutBlockContainer,
    node_id: NodeId,
    inputs: LayoutInput,
    block_ctx: Option<&mut BlockContext<'_>>,
) -> LayoutOutput {
    let LayoutInput { known_dimensions, parent_size, run_mode, .. } = inputs;
    let style = tree.get_block_container_style(node_id);

    // Pull these out earlier to avoid borrowing issues
    let overflow = style.overflow();
    let is_scroll_container = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
    let contain = style.contain();
    // css-align-3 §5.1.1: a non-`normal` `align-content` makes a block container establish an
    // independent formatting context. <https://drafts.csswg.org/css-align-3/#distribution-block>
    // Layout and paint containment also establish an independent formatting context.
    // <https://drafts.csswg.org/css-contain-2/#containment-layout>
    let establishes_new_bfc = is_scroll_container
        || style.align_content().keyword != AlignContentKeyword::Normal
        || contain.establishes_independent_formatting_context();
    let aspect_ratio = style.aspect_ratio();
    let padding = style.padding().resolve_or_zero(parent_size.width, |val, basis| tree.calc(val, basis));
    let border = style.border().resolve_or_zero(parent_size.width, |val, basis| tree.calc(val, basis));
    let padding_border_size = (padding + border).sum_axes();
    let box_sizing_adjustment =
        if style.box_sizing() == BoxSizing::ContentBox { padding_border_size } else { Size::ZERO };
    // Vellium: a box can be smaller than the scrollbars in it.
    let padding_border_size = padding_border_size - tree.scrollbars_in_border(node_id);

    let min_size = style
        .min_size()
        .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
        .transfer_limits(aspect_ratio, style.size())
        .maybe_add(box_sizing_adjustment);
    let max_size = style
        .max_size()
        .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
        .transfer_limits(aspect_ratio, style.size())
        .maybe_add(box_sizing_adjustment);
    let clamped_style_size = if inputs.sizing_mode == SizingMode::InherentSize {
        style
            .size()
            .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
            .maybe_apply_aspect_ratio(aspect_ratio)
            .maybe_add(box_sizing_adjustment)
            .maybe_clamp(min_size, max_size)
    } else {
        Size::NONE
    };

    drop(style);

    // Vellium: floats in a block reach what comes after it, whatever its own size is.
    let lets_out_floats = block_ctx.is_some() && !establishes_new_bfc && tree.lets_out_floats(node_id);

    // If both min and max in a given axis are set and max <= min then this determines the size in that axis
    let min_max_definite_size = min_size.zip_map(max_size, |min, max| match (min, max) {
        (Some(min), Some(max)) if max <= min => Some(min),
        _ => None,
    });

    let styled_based_known_dimensions =
        known_dimensions.or(min_max_definite_size).or(clamped_style_size).maybe_max(padding_border_size);

    // Vellium: a margin in it can go out of it at the top, whatever its size is.
    let lets_out_margin = run_mode == RunMode::ComputeSize
        && inputs.axis != RequestedAxis::Horizontal
        && inputs.vertical_margins_are_collapsible.start
        && !establishes_new_bfc
        && padding.top == 0.0
        && border.top == 0.0
        && starts_with_margin(tree, node_id);

    // Vellium: the margins of a block without a height collapse through it.
    let collapses = block_ctx.is_some() && !establishes_new_bfc && styled_based_known_dimensions.height == Some(0.0);

    // Short-circuit layout if the container's size is fully determined by the container's size and the run mode
    // is ComputeSize (and thus the container's size is all that we're interested in)
    if run_mode == RunMode::ComputeSize {
        if let (Size { width: Some(width), height: Some(height) }, false) =
            (styled_based_known_dimensions, lets_out_floats || lets_out_margin || collapses)
        {
            return LayoutOutput::from_outer_size(Size { width, height });
        }

        // We can also short-circuit if the width is known and only the width has been requested.
        if inputs.axis == RequestedAxis::Horizontal {
            if let Some(width) = styled_based_known_dimensions.width {
                return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
            }
        }
    }

    // Unwrap the block formatting context if one was passed, or else create a new one
    debug_log!("BLOCK");
    let mut output = match block_ctx {
        Some(inherited_bfc) if !establishes_new_bfc => compute_inner(
            tree,
            node_id,
            LayoutInput { known_dimensions: styled_based_known_dimensions, ..inputs },
            inherited_bfc,
        ),
        _ => {
            let mut root_bfc = BlockFormattingContext::new();
            let mut root_ctx = root_bfc.root_block_context();
            compute_inner(
                tree,
                node_id,
                LayoutInput { known_dimensions: styled_based_known_dimensions, ..inputs },
                &mut root_ctx,
            )
        }
    };

    // Layout containment suppresses the box's baseline for baseline-alignment purposes
    if contain.suppresses_baseline() {
        output.baselines = Baselines::NONE;
    }

    output
}

/// Vellium: whether the first thing in a block can be a margin.
fn starts_with_margin(tree: &impl LayoutBlockContainer, node: NodeId) -> bool {
    for child in tree.child_ids(node) {
        let style = tree.get_block_child_style(child);
        if style.position().is_out_of_flow()
            || style.float().is_floated()
            || style.box_generation_mode() == BoxGenerationMode::None
        {
            continue;
        }
        let zero = LengthPercentageAuto::ZERO;
        let nothing = LengthPercentage::ZERO;
        if style.margin().top != zero || style.margin().bottom != zero || starts_with_margin(tree, child) {
            return true;
        }
        let may_be_empty = tree.child_count(child) == 0
            && style.size().height.is_auto()
            && [style.padding(), style.border()].iter().all(|side| side.top == nothing && side.bottom == nothing);
        if !may_be_empty {
            return false;
        }
    }
    false
}

/// Computes the layout of [`LayoutBlockContainer`] according to the block layout algorithm
fn compute_inner(
    tree: &mut impl LayoutBlockContainer,
    node_id: NodeId,
    inputs: LayoutInput,
    #[allow(unused_mut)] mut block_ctx: &mut BlockContext<'_>,
) -> LayoutOutput {
    let LayoutInput {
        known_dimensions, parent_size, available_space, run_mode, vertical_margins_are_collapsible, ..
    } = inputs;

    let style = tree.get_block_container_style(node_id);
    let raw_padding = style.padding();
    let raw_border = style.border();
    let raw_margin = style.margin();
    let aspect_ratio = style.aspect_ratio();
    let padding = raw_padding.resolve_or_zero(parent_size.width, |val, basis| tree.calc(val, basis));
    let border = raw_border.resolve_or_zero(parent_size.width, |val, basis| tree.calc(val, basis));
    let direction = style.direction();

    // Scrollbar gutters are reserved when the `overflow` property is set to `Overflow::Scroll`.
    // However, the axis are switched (transposed) because a node that scrolls vertically needs
    // *horizontal* space to be reserved for a scrollbar
    let scrollbar_gutter = {
        let offsets = style.overflow().transpose().map(|overflow| match overflow {
            Overflow::Scroll => style.scrollbar_width(),
            _ => 0.0,
        });
        match direction {
            Direction::Ltr => Rect { top: 0.0, left: 0.0, right: offsets.x, bottom: offsets.y },
            Direction::Rtl => Rect { top: 0.0, left: offsets.x, right: 0.0, bottom: offsets.y },
        }
    };
    let padding_border = padding + border;
    let padding_border_size = padding_border.sum_axes();
    let content_box_inset = padding_border + scrollbar_gutter;

    let box_sizing_adjustment =
        if style.box_sizing() == BoxSizing::ContentBox { padding_border_size } else { Size::ZERO };
    let padding_border_size = padding_border_size - tree.scrollbars_in_border(node_id);
    let size = style
        .size()
        .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment);
    let min_size = style
        .min_size()
        .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
        .transfer_limits(aspect_ratio, style.size())
        .maybe_add(box_sizing_adjustment);
    let max_size = style
        .max_size()
        .maybe_resolve(parent_size, |val, basis| tree.calc(val, basis))
        .transfer_limits(aspect_ratio, style.size())
        .maybe_add(box_sizing_adjustment);

    // css-sizing-4: a definite size in one axis transfers through `aspect-ratio`
    // to make the other definite. Deriving it from `known_dimensions` self-gates
    // the transfer — a block parent fills an axis only when it's a real
    // constraint (e.g. the stretched width at final layout) and leaves it None
    // while probing intrinsic sizes, so measure passes stay content-based. Only a
    // newly-filled axis is adopted (and clamped); an incoming known size is left
    // as the parent resolved it (re-clamping would undo padding/border overrides).
    let known_dimensions = {
        let derived = known_dimensions.maybe_apply_aspect_ratio(aspect_ratio).maybe_clamp(min_size, max_size);
        Size { width: known_dimensions.width.or(derived.width), height: known_dimensions.height.or(derived.height) }
    };
    let percentage_basis_dimensions = Size {
        width: known_dimensions.width,
        // Vellium: a height that comes from the content is not what percentages go by.
        height: tree
            .percentage_height(node_id)
            .or(known_dimensions.height.filter(|_| inputs.known_dimensions_are_definite.height)),
    };
    let measures_content = known_dimensions.height.is_none() && tree.percentage_height(node_id).is_some();
    let container_content_box_size = percentage_basis_dimensions.maybe_sub(content_box_inset.sum_axes());

    let overflow = style.overflow();
    let is_scroll_container = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
    let establishes_new_bfc = is_scroll_container
        || style.align_content().keyword != AlignContentKeyword::Normal
        || style.contain().establishes_independent_formatting_context();

    // Determine margin collapsing behaviour
    //
    // Whether a child's margins could collapse through each of this box's block-axis edges: the
    // box does not establish a new BFC and has neither border nor padding on that side.
    let children_margins_adjoin_own_edges = Line {
        start: vertical_margins_are_collapsible.start
            && !establishes_new_bfc
            && !style.position().is_out_of_flow()
            && padding.top == 0.0
            && border.top == 0.0,
        end: vertical_margins_are_collapsible.end
            && !establishes_new_bfc
            && !style.position().is_out_of_flow()
            && padding.bottom == 0.0
            && border.bottom == 0.0,
    };
    let own_margins_collapse_with_children = Line {
        start: children_margins_adjoin_own_edges.start,
        // Vellium: a height that comes from the content has no such margin in it, but one by the ratio has.
        end: children_margins_adjoin_own_edges.end
            && (measures_content
                || size.height.is_none() && !(aspect_ratio.is_some() && known_dimensions.height.is_some())),
    };
    let has_styles_preventing_being_collapsed_through = !style.is_block()
        || block_ctx.is_bfc_root()
        || establishes_new_bfc
        || style.position().is_out_of_flow()
        || padding.top > 0.0
        || padding.bottom > 0.0
        || border.top > 0.0
        || border.bottom > 0.0;

    let text_align = style.text_align();
    let align_content = style.align_content();
    let justify_items = style.justify_items();
    drop(style);

    // 1. Generate items
    let mut items = generate_item_list(tree, node_id, container_content_box_size, justify_items);

    // 2. Compute container width
    let container_outer_width = known_dimensions.width.unwrap_or_else(|| {
        let available_width = available_space.width.maybe_sub(content_box_inset.horizontal_axis_sum());
        let intrinsic_width = determine_content_based_container_width(tree, &items, available_width)
            + content_box_inset.horizontal_axis_sum();
        intrinsic_width.maybe_clamp(min_size.width, max_size.width).maybe_max(Some(padding_border_size.width))
    });

    // Short-circuit if computing size and both dimensions known
    let lets_out_floats = !block_ctx.is_bfc_root() && !establishes_new_bfc && tree.lets_out_floats(node_id);
    let lets_out_margin = run_mode == RunMode::ComputeSize
        && own_margins_collapse_with_children.start
        && starts_with_margin(tree, node_id);
    let collapses = !has_styles_preventing_being_collapsed_through && known_dimensions.height == Some(0.0);
    if let (RunMode::ComputeSize, Some(container_outer_height), false) =
        (run_mode, known_dimensions.height, lets_out_floats || lets_out_margin || collapses)
    {
        return LayoutOutput::from_outer_size(Size { width: container_outer_width, height: container_outer_height });
    }

    // We can also short-circuit if the width is known and only the width has been requested.
    if run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal {
        return LayoutOutput::from_outer_size(Size { width: container_outer_width, height: 0.0 });
    }

    // Under `SizingMode::ContentSize` the container's own `height`/`min-height` are ignored,
    // so they cannot serve as the percentage basis for children either
    // (https://drafts.csswg.org/css-flexbox/#min-size-auto: the content size suggestion
    // must not be influenced by the item's specified height).
    let container_percentage_resolution_height = percentage_basis_dimensions
        .height
        .or(if inputs.sizing_mode == SizingMode::InherentSize { size.height.maybe_max(min_size.height) } else { None });

    // 3. Perform final item layout and return content height
    //
    // Percentage padding and borders resolve against the *containing block's* width
    // (`parent_size`), not the box's own width. These only differ when the box has a
    // non-stretch width. Fall back to the box's own width when the parent size is
    // unknown (e.g. at the root of the layout tree).
    let percentage_resolution_width = parent_size.width.unwrap_or(container_outer_width);
    let resolved_padding =
        raw_padding.resolve_or_zero(Some(percentage_resolution_width), |val, basis| tree.calc(val, basis));
    let resolved_border =
        raw_border.resolve_or_zero(Some(percentage_resolution_width), |val, basis| tree.calc(val, basis));
    let resolved_content_box_inset = resolved_padding + resolved_border + scrollbar_gutter;
    #[cfg_attr(not(feature = "content_size"), allow(unused_mut))]
    let (
        mut inflow_overflow_rect,
        mut intrinsic_outer_height,
        first_child_top_margin_set,
        last_child_bottom_margin_set,
        mut first_baseline,
    ) = perform_final_layout_on_in_flow_children(
        tree,
        run_mode,
        &mut items,
        container_outer_width,
        container_percentage_resolution_height,
        resolved_content_box_inset,
        resolved_border,
        #[cfg(feature = "content_size")]
        resolved_padding,
        text_align,
        justify_items,
        direction,
        own_margins_collapse_with_children,
        children_margins_adjoin_own_edges,
        #[cfg(feature = "content_size")]
        is_scroll_container,
        block_ctx,
    );

    // Vellium: with `-webkit-line-clamp` the content can end before its last child.
    let cut_height = tree.last_block_child_with_height(node_id).and_then(|(last, counts)| {
        let item = items.iter().find(|item| item.node_id == last)?;
        let layout = item.final_layout.as_ref()?;
        let inner_width = container_outer_width - resolved_content_box_inset.horizontal_axis_sum();
        let percentage_height =
            container_percentage_resolution_height.maybe_sub(resolved_content_box_inset.vertical_axis_sum());
        let parent_size = Size { width: Some(inner_width.max(0.0)), height: percentage_height };
        let offset = resolve_relative_offset(item, parent_size, direction, tree).y;
        let height = counts.unwrap_or(layout.size.height);
        Some(layout.location.y - offset + height + resolved_content_box_inset.bottom)
    });
    let cut_height = match cut_height {
        Some(height) if tree.is_group(node_id) => {
            tree.note_group_height(node_id, height);
            None
        }
        cut_height => cut_height,
    };
    if let Some(height) = cut_height {
        intrinsic_outer_height = height;
    }

    // Root BFCs contain floats: the content height extends to the bottom margin edge of any
    // floated descendant, and the container's bottom padding and border sit below that
    if (block_ctx.is_bfc_root() || establishes_new_bfc) && tree.grows_with_floats(node_id) {
        intrinsic_outer_height = intrinsic_outer_height
            .max(block_ctx.floated_content_height_contribution() + resolved_content_box_inset.bottom);
    }

    let container_outer_height = known_dimensions
        .height
        .unwrap_or(intrinsic_outer_height.maybe_clamp(min_size.height, max_size.height))
        .maybe_max(Some(padding_border_size.height));
    let final_outer_size = Size { width: container_outer_width, height: container_outer_height };

    // CSS2 §8.3.1: the bottom margin of a block with `height: auto` collapses with its last
    // in-flow child's bottom margin only if the box's `min-height` is less than the box's
    // used height. When `min-height` determines the used height, the last child's bottom
    // margin no longer adjoins the box's bottom edge, so it stays inside the box instead of
    // collapsing with the box's own bottom margin.
    // Vellium: nor does it in Chromium when `max-height` cuts the content off before that edge.
    let height_constrained_by_min_height = matches!(min_size.height, Some(h) if h > 0.0 && h >= container_outer_height);
    let height_cut_by_max_height =
        known_dimensions.height.is_none() && matches!(max_size.height, Some(h) if h < intrinsic_outer_height);
    let own_bottom_margin_collapses_with_children =
        own_margins_collapse_with_children.end && !height_constrained_by_min_height && !height_cut_by_max_height
            && cut_height.is_none();

    // Apply `align-content` to in-flow non-floated items if requested. The per-item layouts were
    // held back in `item.final_layout` so that this step can shift `location.y` before tree commit.
    //
    // For block layout the entire stack of in-flow children is treated as a single alignment
    // subject. That means distribution keywords (`space-between`, `space-around`,
    // `space-evenly`, `stretch`) must invoke the single-subject fallback unconditionally —
    // which is what passing `num_items = 1` to `apply_alignment_fallback` does. The whole
    // group then shifts by one offset, with zero inter-item gap.
    if align_content.keyword != AlignContentKeyword::Normal {
        let container_inner_height = container_outer_height - resolved_content_box_inset.vertical_axis_sum();
        let inflow_content_height = intrinsic_outer_height - resolved_content_box_inset.vertical_axis_sum();
        let free_space = container_inner_height - inflow_content_height;
        let group_offset = compute_block_align_content_offset(align_content, free_space);
        first_baseline = first_baseline.map(|baseline| baseline + group_offset);
        for item in items.iter_mut() {
            if let Some(layout) = item.final_layout.as_mut() {
                layout.location.y += group_offset;
            }
            // The static positions of out-of-flow children move with the in-flow content
            if item.position.is_out_of_flow() {
                item.static_position.y += group_offset;
            }
        }
        let any_in_flow = items.iter().any(|item| item.final_layout.is_some());
        if any_in_flow {
            #[cfg(feature = "content_size")]
            {
                inflow_overflow_rect = Rect::ZERO;
                let overflow_container = ScrollableOverflowContainer {
                    parent_is_scroll_container: is_scroll_container,
                    parent_size: final_outer_size - resolved_border.sum_axes() - scrollbar_gutter.sum_axes(),
                    reversed: Point { x: direction.is_rtl(), y: false },
                    padding: resolved_padding,
                };
                for item in items.iter() {
                    if let Some(layout) = item.final_layout.as_ref() {
                        let contribution_location = Point {
                            x: layout.location.x - resolved_border.left - scrollbar_gutter.left,
                            y: layout.location.y - resolved_border.top,
                        };
                        inflow_overflow_rect = inflow_overflow_rect.union(compute_scrollable_overflow_contribution(
                            contribution_location,
                            layout.size,
                            layout.scrollable_overflow_rect.rect(),
                            layout.border,
                            item.overflow,
                            item.contain,
                            &overflow_container,
                            layout.margin.map(|value| value.min(0.0)),
                        ));
                    }
                }
            }
        }
    }

    // Determine whether this node can be collapsed through
    let all_in_flow_children_can_be_collapsed_through = items.iter().all(|item| {
        if item.float.is_floated() {
            return true;
        }
        item.position.is_out_of_flow() || item.can_be_collapsed_through
    });
    // CSS2 §8.3.1: a box's top and bottom margins collapse through it only if its *used* height
    // is zero, so `height`/`min-height`/`max-height` are judged by the height they resolve to
    // (e.g. `height: 1px; max-height: 0` collapses, `min-height: 1%` under an auto-height
    // parent collapses) rather than by their computed values.
    let can_be_collapsed_through = !has_styles_preventing_being_collapsed_through
        && container_outer_height == 0.0
        && all_in_flow_children_can_be_collapsed_through;

    let mut output = LayoutOutput {
        size: final_outer_size,
        #[cfg(feature = "content_size")]
        scrollable_overflow_rect: crate::tree::ScrollableOverflow::ZERO,
        baselines: Baselines::from_first(first_baseline),
        top_margin: if own_margins_collapse_with_children.start {
            first_child_top_margin_set
        } else {
            let margin_top = raw_margin.top.resolve_or_zero(parent_size.width, |val, basis| tree.calc(val, basis));
            CollapsibleMarginSet::from_margin(margin_top)
        },
        bottom_margin: if own_bottom_margin_collapses_with_children {
            last_child_bottom_margin_set
        } else {
            let margin_bottom =
                raw_margin.bottom.resolve_or_zero(parent_size.width, |val, basis| tree.calc(val, basis));
            CollapsibleMarginSet::from_margin(margin_bottom)
        },
        margins_can_collapse_through: can_be_collapsed_through,
        oof_candidates: OofCandidates::NONE,
        oof_positioning_area: None,
    };

    // Short-circuit if computing size.
    //
    // Note: it is important that we return the margin-collapsing related outputs here as Parent block containers
    // rely on the `top_margin`/`bottom_margin` of their children to compute their own intrinsic height.
    if run_mode == RunMode::ComputeSize {
        return output;
    }

    // Commit deferred child layouts to the tree.
    for item in items.iter() {
        if let Some(layout) = item.final_layout.as_ref() {
            tree.set_unrounded_layout(item.node_id, layout);
        }
    }

    // 4. Collect out-of-flow candidates in document order (direct out-of-flow children plus
    // candidates bubbled from in-flow children's subtrees). These are laid out by the
    // out-of-flow positioning pass (`compute_oof_layout`), which runs after this algorithm.
    let mut candidates = OofCandidates::new();
    for item in items.iter_mut() {
        if item.position.is_out_of_flow() {
            // The static-position rectangle of an out-of-flow child of a block container spans
            // the container's content box in the inline axis, and is a zero-height line at the
            // child's hypothetical position in the block axis. The child's self-alignment
            // properties determine how it is aligned within that rectangle.
            // <https://www.w3.org/TR/css-position-3/#staticpos-rect>
            let inline_area = Line {
                start: resolved_content_box_inset.left,
                end: container_outer_width - resolved_content_box_inset.right,
            };
            let block_area = Line { start: item.static_position.y, end: item.static_position.y };
            // A `justify_self` of `None` takes the container's `justify-items`. Block containers have
            // no `align-items`, so an `align_self` of `None` behaves as `normal`.
            let justify_self =
                item.justify_self.unwrap_or(justify_items).resolve_self_relative(item.direction, direction, true);
            let align_self =
                item.align_self.unwrap_or(AlignItems::NORMAL).resolve_self_relative(item.direction, direction, false);
            candidates.push(OofCandidate {
                node: item.node_id,
                order: item.order,
                position: item.position,
                static_position: Point {
                    x: AxisStaticPosition::from_alignment(justify_self, inline_area, direction.is_rtl()),
                    y: AxisStaticPosition::from_alignment(align_self, block_area, false),
                },
            });
        } else if !item.oof_candidates.is_empty() {
            // Translate anchors from item-relative to container-relative coordinates
            if let Some(layout) = item.final_layout.as_ref() {
                item.oof_candidates.translate(layout.location);
            }
            candidates.append(&mut item.oof_candidates);
        }
    }

    let absolute_position_inset = resolved_border + scrollbar_gutter;
    let absolute_position_area = final_outer_size - absolute_position_inset.sum_axes();
    let absolute_position_offset = Point { x: absolute_position_inset.left, y: absolute_position_inset.top };
    output.oof_candidates = candidates;
    output.oof_positioning_area =
        Some(OofPositioningArea { size: absolute_position_area, offset: absolute_position_offset });

    #[cfg(feature = "content_size")]
    {
        let client_width =
            (final_outer_size.width - resolved_border.horizontal_axis_sum() - scrollbar_gutter.horizontal_axis_sum())
                .max(0.0);
        if direction.is_rtl() {
            inflow_overflow_rect = inflow_overflow_rect.union(Rect { right: client_width, ..Rect::ZERO });
        }
        if is_scroll_container {
            inflow_overflow_rect = inflow_overflow_rect.union(Rect {
                left: if direction.is_rtl() { (client_width - resolved_padding.left).min(0.0) } else { 0.0 },
                right: if direction.is_rtl() { client_width } else { resolved_padding.right },
                top: 0.0,
                bottom: resolved_padding.bottom,
            });
        }
        output.scrollable_overflow_rect = finalize_scrollable_overflow(
            inflow_overflow_rect,
            final_outer_size - resolved_border.sum_axes() - scrollbar_gutter.sum_axes(),
            Point { x: direction.is_rtl(), y: false },
            is_scroll_container,
        );
    }

    // 5. Perform hidden layout on hidden children
    let len = tree.child_count(node_id);
    for order in 0..len {
        let child = tree.get_child_id(node_id, order);
        let child_style = tree.get_block_child_style(child);
        if child_style.box_generation_mode() == BoxGenerationMode::None {
            drop(child_style);
            tree.set_unrounded_layout(child, &Layout::with_order(order as u32));
            tree.perform_child_layout(
                child,
                Size::NONE,
                Size::NONE,
                Size::MAX_CONTENT,
                SizingMode::InherentSize,
                Line::FALSE,
            );
        }
    }

    output
}

/// Create a `Vec` of `BlockItem` structs where each item in the `Vec` represents a child of the current node
#[inline]
fn generate_item_list(
    tree: &impl LayoutBlockContainer,
    node: NodeId,
    node_inner_size: Size<Option<f32>>,
    justify_items: AlignItems,
) -> BlockItems {
    tree.child_ids(node)
        .map(|child_node_id| (child_node_id, tree.get_block_child_style(child_node_id)))
        .filter(|(_, style)| style.box_generation_mode() != BoxGenerationMode::None)
        .enumerate()
        .map(|(order, (child_node_id, child_style))| {
            let aspect_ratio = child_style.aspect_ratio();
            let padding =
                child_style.padding().resolve_or_zero(node_inner_size.width, |val, basis| tree.calc(val, basis));
            let border =
                child_style.border().resolve_or_zero(node_inner_size.width, |val, basis| tree.calc(val, basis));
            let pb_sum = (padding + border).sum_axes();
            let box_sizing_adjustment =
                if child_style.box_sizing() == BoxSizing::ContentBox { pb_sum } else { Size::ZERO };

            let position = child_style.position();
            let overflow = child_style.overflow();

            let float = child_style.float();
            let is_not_floated = float == Float::None;

            let is_block = child_style.is_block();
            let is_table = child_style.is_table();
            let is_compressible_replaced = child_style.is_compressible_replaced();
            let min_content_width_cap =
                child_style.compressed_width(pb_sum.width, |val, basis| tree.calc(val, basis));
            let is_scroll_container = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
            let contain = child_style.contain();

            let is_in_same_bfc: bool = is_block
                && !is_table
                && !position.is_out_of_flow()
                && is_not_floated
                && !is_scroll_container
                && !contain.establishes_independent_formatting_context()
                && child_style.align_content().keyword == AlignContentKeyword::Normal;

            BlockItem {
                node_id: child_node_id,
                order: order as u32,
                is_table,
                is_compressible_replaced,
                min_content_width_cap,
                is_in_same_bfc,
                float,
                clear: child_style.clear(),
                size_style: child_style.size().map_width(|width| {
                    let stretches =
                        || child_style.justify_self().unwrap_or(justify_items).keyword == AlignItemsKeyword::Stretch;
                    if width.is_auto() && tree.fits_content(child_node_id) && !stretches() {
                        Dimension::fit_content()
                    } else {
                        width
                    }
                }),
                size: child_style
                    .size()
                    .maybe_resolve(node_inner_size, |val, basis| tree.calc(val, basis))
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment),
                min_size: child_style
                    .min_size()
                    .maybe_resolve(node_inner_size, |val, basis| tree.calc(val, basis))
                    .transfer_limits(aspect_ratio, child_style.size())
                    .maybe_add(box_sizing_adjustment),
                max_size: child_style
                    .max_size()
                    .maybe_resolve(node_inner_size, |val, basis| tree.calc(val, basis))
                    .transfer_limits(aspect_ratio, child_style.size())
                    .maybe_add(box_sizing_adjustment),
                overflow,
                contain,
                scrollbar_width: child_style.scrollbar_width(),
                position,
                direction: child_style.direction(),
                align_self: child_style.align_self(),
                justify_self: child_style.justify_self(),
                inset: child_style.inset(),
                margin: child_style.margin(),
                padding,
                border,
                padding_border_sum: pb_sum - tree.scrollbars_in_border(child_node_id),

                // Fields to be computed later (for now we initialise with dummy values)
                computed_size: Size::zero(),
                static_position: Point::zero(),
                can_be_collapsed_through: false,
                final_layout: None,
                oof_candidates: OofCandidates::new(),
            }
        })
        .collect()
}

/// Resolve the `stretch` sizing keyword for an item's height style. In the block axis the
/// intrinsic sizing keywords (`min-content`, `max-content`, `fit-content`, `fit-content(...)`)
/// are all equal to the content size, which is what an auto height already resolves to, so
/// only `stretch` requires explicit resolution.
///
/// Each of the item's block-axis margins is subtracted from the stretch size unless it is
/// flagged in `margins_treated_as_zero`: when stretching a block-level box, a margin that
/// could collapse through the corresponding edge of the containing block (which has neither
/// border nor padding on that side and does not establish a new BFC) is treated as zero.
/// <https://github.com/w3c/csswg-drafts/issues/11044#issuecomment-2599101601>
/// <https://github.com/w3c/csswg-drafts/issues/13260>
#[inline]
fn resolve_stretch_height(
    height_style: Dimension,
    container_inner_height: Option<f32>,
    item_margin: Rect<f32>,
    margins_treated_as_zero: Line<bool>,
) -> Option<f32> {
    if !height_style.is_stretch() {
        return None;
    }
    let mut height = container_inner_height?;
    if !margins_treated_as_zero.start {
        height -= item_margin.top;
    }
    if !margins_treated_as_zero.end {
        height -= item_margin.bottom;
    }
    Some(height)
}

/// Compute the offset applied to a box by its `inset` if it is `position: relative` (CSS2.2 9.4.3).
///
/// Percentages resolve against the containing block's content box (`parent_size`); a percentage
/// that cannot be resolved behaves as `auto`. If both insets in an axis are non-auto, `top` wins
/// over `bottom`, and `left` wins over `right` in LTR (`right` over `left` in RTL).
#[inline]
fn resolve_relative_offset(
    item: &BlockItem,
    parent_size: Size<Option<f32>>,
    direction: Direction,
    tree: &impl LayoutPartialTree,
) -> Point<f32> {
    if item.position != Position::Relative {
        return Point::ZERO;
    }
    let inset = item.inset.zip_size(parent_size, |p, s| p.maybe_resolve(s, |val, basis| tree.calc(val, basis)));
    let x = if direction.is_rtl() {
        inset.right.map(|x| -x).or(inset.left)
    } else {
        inset.left.or(inset.right.map(|x| -x))
    };
    Point { x: x.unwrap_or(0.0), y: inset.top.or(inset.bottom.map(|x| -x)).unwrap_or(0.0) }
}

/// Compute the content-based width in the case that the width of the container is not known
#[inline]
fn determine_content_based_container_width(
    tree: &mut impl LayoutPartialTree,
    items: &[BlockItem],
    available_width: AvailableSpace,
) -> f32 {
    let available_space = Size { width: available_width, height: AvailableSpace::MinContent };

    let mut max_child_width = 0.0;
    let mut float_contribution = FloatIntrinsicWidthCalculator::new(available_width);
    for item in items.iter().filter(|item| !item.position.is_out_of_flow()) {
        // Vellium: a table is as wide as its content needs, whatever its `width`.
        let known_dimensions =
            if item.is_table { Size::NONE } else { item.size.maybe_clamp(item.min_size, item.max_size) };

        let item_x_margin_sum = item
            .margin
            .resolve_or_zero(available_space.width.into_option(), |val, basis| tree.calc(val, basis))
            .horizontal_axis_sum();
        let width = known_dimensions.width.unwrap_or_else(|| {
            let item_available_width =
                match resolve_sizing_keyword(item.size_style.width, None, None, |val, basis| tree.calc(val, basis)) {
                    Some(SizingKeywordResolution::Measure(available_width)) => available_width,
                    Some(SizingKeywordResolution::Exact(width)) => AvailableSpace::Definite(width),
                    None => available_space.width.maybe_sub(item_x_margin_sum),
                };
            let width = tree.measure_child_size(
                item.node_id,
                known_dimensions,
                Size::NONE,
                Size { width: item_available_width, height: available_space.height },
                SizingMode::InherentSize,
                crate::AbsoluteAxis::Horizontal,
                // Must match the value passed when laying the item out (see `Cache`)
                if item.is_in_same_bfc { Line::TRUE } else { Line::FALSE },
            );
            // The cap is the item's min-content contribution, so its fit-content contribution is
            // min(max-content, max(cap, available))
            match (item.min_content_width_cap, item_available_width) {
                (Some(cap), AvailableSpace::MinContent) => width.min(cap).maybe_max(item.min_size.width),
                (Some(cap), AvailableSpace::Definite(available)) => {
                    width.min(cap.max(available)).maybe_max(item.min_size.width)
                }
                _ => width,
            }
        });

        let width = f32_max(width, item.padding_border_sum.width) + item_x_margin_sum;

        if let Some(direction) = item.float.float_direction() {
            float_contribution.add_float(width, direction, item.clear);
            continue;
        }
        if item.is_in_same_bfc {
            float_contribution.add_block();
        } else {
            let margin =
                item.margin.resolve_or_zero(available_space.width.into_option(), |val, basis| tree.calc(val, basis));
            let margins = FloatInsets::new(margin.left, margin.right);
            float_contribution.add_independent_box(width - item_x_margin_sum, margins, item.clear);
        }

        max_child_width = f32_max(max_child_width, width);
    }

    {
        max_child_width = max_child_width.max(float_contribution.result());
    }

    max_child_width
}

/// Resolve the known dimensions an in-flow block-level item is laid out with
#[allow(clippy::too_many_arguments)]
fn block_item_known_dimensions(
    tree: &mut impl LayoutBlockContainer,
    item: &BlockItem,
    stretch_width: f32,
    container_inner_width: f32,
    container_percentage_resolution_height: Option<f32>,
    item_non_auto_margin: Rect<f32>,
    children_margins_adjoin_own_edges: Line<bool>,
    parent_size: Size<Option<f32>>,
    is_stretch: bool,
    is_fit_content: bool,
) -> Size<Option<f32>> {
    // Unless stretched, tables and compressible replaced elements resolve their own width
    // <https://www.w3.org/TR/CSS22/visudet.html#block-replaced-width>
    if (item.is_table || item.is_compressible_replaced) && !is_stretch {
        // Vellium: `stretch` is as large for them as for any other box.
        Size {
            width: item.size_style.width.is_stretch().then_some(stretch_width),
            height: resolve_stretch_height(
                item.size_style.height,
                container_percentage_resolution_height,
                item_non_auto_margin,
                children_margins_adjoin_own_edges,
            ),
        }
        .maybe_clamp(item.min_size, item.max_size)
    } else {
        // The automatic width of a block-level box whose `justify-self` is neither `normal` nor `stretch`
        // is equivalent to `fit-content` rather than `stretch`
        let width_style = if is_fit_content && item.size_style.width.is_auto() {
            Dimension::fit_content()
        } else {
            item.size_style.width
        };

        // Items with a sizing keyword width (min-content, max-content, fit-content,
        // fit-content(...), stretch) resolve their width either directly or by measuring
        // the item under the corresponding available space constraint
        let keyword_width =
            resolve_sizing_keyword(width_style, Some(stretch_width), Some(container_inner_width), |val, basis| {
                tree.calc(val, basis)
            })
            .map(|resolution| match resolution {
                SizingKeywordResolution::Exact(width) => width,
                SizingKeywordResolution::Measure(item_available_width) => tree.measure_child_size(
                    item.node_id,
                    Size::NONE,
                    parent_size,
                    Size { width: item_available_width, height: AvailableSpace::MaxContent },
                    SizingMode::InherentSize,
                    crate::AbsoluteAxis::Horizontal,
                    // Must match the value passed when laying the item out (see `Cache`)
                    if item.is_in_same_bfc { Line::TRUE } else { Line::FALSE },
                ),
            });

        let keyword_height = resolve_stretch_height(
            item.size_style.height,
            container_percentage_resolution_height,
            item_non_auto_margin,
            children_margins_adjoin_own_edges,
        );

        item.size
            .map_width(|width| {
                Some(
                    width
                        .or(keyword_width)
                        .unwrap_or(stretch_width)
                        .maybe_clamp(item.min_size.width, item.max_size.width),
                )
            })
            .map_height(|height| height.or(keyword_height))
            .maybe_clamp(item.min_size, item.max_size)
    }
}

/// Compute each child's final size and position
#[inline]
#[allow(clippy::too_many_arguments)]
fn perform_final_layout_on_in_flow_children<Tree: LayoutBlockContainer>(
    tree: &mut Tree,
    run_mode: RunMode,
    items: &mut [BlockItem],
    container_outer_width: f32,
    container_percentage_resolution_height: Option<f32>,
    resolved_content_box_inset: Rect<f32>,
    resolved_border: Rect<f32>,
    #[cfg(feature = "content_size")] resolved_padding: Rect<f32>,
    text_align: TextAlign,
    justify_items: AlignItems,
    direction: Direction,
    own_margins_collapse_with_children: Line<bool>,
    children_margins_adjoin_own_edges: Line<bool>,
    #[cfg(feature = "content_size")] is_scroll_container: bool,
    block_ctx: &mut BlockContext<'_>,
) -> (Rect<f32>, f32, CollapsibleMarginSet, CollapsibleMarginSet, Option<f32>) {
    // Resolve container_inner_width for sizing child nodes using initial content_box_inset
    let container_inner_width = (container_outer_width - resolved_content_box_inset.horizontal_axis_sum()).max(0.0);
    #[cfg(feature = "content_size")]
    let overflow_container = ScrollableOverflowContainer {
        parent_is_scroll_container: is_scroll_container,
        parent_size: Size { width: container_inner_width + resolved_padding.horizontal_axis_sum(), height: 0.0 },
        reversed: Point { x: direction.is_rtl(), y: false },
        padding: resolved_padding,
    };
    let container_percentage_resolution_height =
        container_percentage_resolution_height.maybe_sub(resolved_content_box_inset.vertical_axis_sum());
    let parent_size = Size { width: Some(container_inner_width), height: container_percentage_resolution_height };
    // Vertical available space in block flow is indefinite, NOT a min-content
    // constraint: MaxContent is taffy's representation of "indefinite".
    // Passing MinContent here made every descendant grid believe it was being
    // sized under a min-content constraint, in which the maximize-tracks step
    // has zero free space — so auto rows containing only scroll-container
    // items (overflow != visible, automatic minimum size = 0) collapsed to
    // zero height. Browsers size such rows to the item's content.
    let available_space =
        Size { width: AvailableSpace::Definite(container_inner_width), height: AvailableSpace::MaxContent };

    block_ctx.set_width(container_outer_width);
    block_ctx
        .apply_content_box_inset(FloatInsets::new(resolved_content_box_inset.left, resolved_content_box_inset.right));

    // If this block's top margin does not collapse with its children's then the position of its
    // top margin strut is resolved relative to it, and floats adjoining ancestor struts do not
    // adjoin this block's strut.
    if !own_margins_collapse_with_children.start {
        block_ctx.commit_strut();
    }

    #[cfg_attr(not(feature = "content_size"), allow(unused_mut))]
    let mut inflow_overflow_rect = Rect::ZERO;
    let mut committed_y_offset = resolved_content_box_inset.top;
    let mut y_offset_for_absolute = resolved_content_box_inset.top;
    let mut first_child_top_margin_set = CollapsibleMarginSet::ZERO;
    let mut active_collapsible_margin_set = CollapsibleMarginSet::ZERO;
    let mut is_collapsing_with_first_margin_set = true;
    let mut first_baseline: Option<f32> = None;
    // Whether the active margin set contains the margins of a self-collapsing element with
    // clearance. Such margins collapse with the margins of following siblings but the resulting
    // margin does not collapse with the bottom margin of the parent block.
    let mut active_margin_set_has_clearance = false;

    let mut has_active_floats = block_ctx.has_floats();

    for item in items.iter_mut() {
        if item.position.is_out_of_flow() {
            let x = match direction {
                Direction::Ltr => resolved_content_box_inset.left,
                Direction::Rtl => container_outer_width - resolved_content_box_inset.right,
            };
            item.static_position = Point { x, y: y_offset_for_absolute }
        } else {
            let item_margin = item
                .margin
                .map(|margin| margin.resolve_to_option(container_inner_width, |val, basis| tree.calc(val, basis)));
            let item_non_auto_margin = item_margin.map(|m| m.unwrap_or(0.0));
            let item_non_auto_x_margin_sum = item_non_auto_margin.horizontal_axis_sum();

            let scrollbar_size = Size {
                width: if item.overflow.y == Overflow::Scroll { item.scrollbar_width } else { 0.0 },
                height: if item.overflow.x == Overflow::Scroll { item.scrollbar_width } else { 0.0 },
            };

            // Handle floated boxes
            if let Some(float_direction) = item.float.float_direction() {
                has_active_floats = true;

                // A float with `width: auto` is shrink-to-fit (fit-content) sized: the available
                // space clamped between its min-content and max-content sizes.
                let available_width = (container_inner_width - item_non_auto_x_margin_sum).max(0.0);
                let (item_known_width, item_available_width) = match resolve_sizing_keyword(
                    item.size_style.width,
                    Some(available_width),
                    Some(container_inner_width),
                    |val, basis| tree.calc(val, basis),
                ) {
                    // Vellium: the width is known when the boxes in it are laid out, so that
                    // percentages are of that.
                    Some(SizingKeywordResolution::Measure(available)) => {
                        let width = tree.measure_child_size(
                            item.node_id,
                            Size::NONE,
                            parent_size,
                            Size { width: available, height: AvailableSpace::MaxContent },
                            SizingMode::InherentSize,
                            crate::AbsoluteAxis::Horizontal,
                            Line::FALSE,
                        );
                        let width = width.maybe_clamp(item.min_size.width, item.max_size.width);
                        (Some(width), AvailableSpace::Definite(width))
                    }
                    Some(SizingKeywordResolution::Exact(width)) => (Some(width), AvailableSpace::Definite(width)),
                    None => (None, AvailableSpace::Definite(available_width)),
                };
                let item_known_height = resolve_stretch_height(
                    item.size_style.height,
                    container_percentage_resolution_height,
                    item_non_auto_margin,
                    // The margins of a float never collapse
                    Line::FALSE,
                );
                let mut item_layout = tree.perform_child_layout(
                    item.node_id,
                    Size { width: item_known_width, height: item_known_height },
                    parent_size,
                    Size { width: item_available_width, height: AvailableSpace::MaxContent },
                    SizingMode::InherentSize,
                    // A float establishes a new block formatting context: its margins do not
                    // collapse with the margins of its children
                    Line::FALSE,
                );
                item.oof_candidates = item_layout.oof_candidates.take();
                let margin_box = item_layout.size + item_non_auto_margin.sum_axes();

                // Floats that occur between collapsing margins are positioned as if they had an otherwise
                // empty anonymous block parent taking part in the flow, so the pending collapsible margins
                // contribute to the float's minimum y position (unless those margins collapse with the
                // container's own top margin, in which case they are applied outside the container).
                //
                // In the latter case the position of the float is not fully resolved: margins contributed
                // by later siblings can still collapse into the strut and move the container (and float).
                // Such floats force clearance on cleared elements whose margins adjoin the same strut.
                //
                // Vellium: a block that only groups others does not move the floats at its start with
                // the margins after them.
                let margins_escape = is_collapsing_with_first_margin_set && own_margins_collapse_with_children.start;
                let adjoins_unresolved_strut = margins_escape && block_ctx.strut.above_group.is_none();
                let y_offset_for_float = if margins_escape {
                    committed_y_offset + block_ctx.strut.float_offset(active_collapsible_margin_set)
                } else {
                    committed_y_offset + active_collapsible_margin_set.resolve()
                };

                let shape =
                    tree.float_shape(item.node_id, item_layout.size, item_non_auto_margin, container_inner_width);
                let mut location = block_ctx.place_floated_box(
                    margin_box,
                    y_offset_for_float,
                    float_direction,
                    item.clear,
                    adjoins_unresolved_strut,
                    shape,
                );

                // Ensure that content that appears after a float does not get positioned before/above the float
                //
                // FIXME: this isn't quite right, because a second float at the same location
                // shouldn't cause content to push down to it's level
                // committed_y_offset = committed_y_offset.max(location.y);
                // y_offset_for_absolute = y_offset_for_absolute.max(location.y);

                // Convert the margin-box location returned by float placement into a border-box location
                // for the output Layout
                location.y += item_non_auto_margin.top;
                location.x += item_non_auto_margin.left;

                // A relatively positioned float is placed as a float first, then offset by its
                // inset. The offset does not affect the placement of other content (CSS 2.2 9.4.3).
                let inset_offset = resolve_relative_offset(item, parent_size, direction, tree);
                location.x += inset_offset.x;
                location.y += inset_offset.y;

                // println!("BLOCK FLOATED BOX ({:?}) {:?}", item.node_id, float_direction);
                // println!("w:{} h:{} x:{}, y:{}", margin_box.width, margin_box.height, location.x, location.y);

                // Deferred to the post-loop pass in `compute_inner` (like in-flow items) so that
                // `align-content` can shift `location.y` before the layout is committed.
                item.final_layout = Some(Layout {
                    order: item.order,
                    size: item_layout.size,
                    #[cfg(feature = "content_size")]
                    scrollable_overflow_rect: item_layout.scrollable_overflow_rect,
                    scrollbar_size,
                    location,
                    padding: item.padding,
                    border: item.border,
                    margin: item_non_auto_margin,
                });

                #[cfg(feature = "content_size")]
                {
                    // TODO: Should the overflow of floated boxes count as "inflow_overflow_rect"
                    // or should it be counted separately?
                    let contribution_location = Point {
                        x: location.x - resolved_content_box_inset.left + resolved_padding.left,
                        y: location.y - resolved_border.top,
                    };
                    inflow_overflow_rect = inflow_overflow_rect.union(compute_scrollable_overflow_contribution(
                        contribution_location,
                        item_layout.size,
                        item_layout.scrollable_overflow_rect.rect(),
                        item.border,
                        item.overflow,
                        item.contain,
                        &overflow_container,
                        item_non_auto_margin.map(|value| value.min(0.0)),
                    ));
                }

                continue;
            }

            // Handle non-floated boxes

            // `justify-self` on an in-flow block-level box (css-align-3 §6.1.1). `None` takes the
            // container's `justify-items`, and `normal` lays the box out according to the default
            // block layout rules. `stretch` does too: the default rules already stretch an
            // auto-width box, so it only differs from `normal` for tables and replaced boxes, which
            // would otherwise resolve their own width.
            let justify_self =
                item.justify_self.unwrap_or(justify_items).resolve_self_relative(item.direction, direction, true);
            let is_stretch = justify_self.keyword == AlignItemsKeyword::Stretch;
            // The (resolved) `justify-self` if it is neither `normal` nor `stretch`
            let non_stretch_justify_self = match justify_self.keyword {
                AlignItemsKeyword::Normal | AlignItemsKeyword::Stretch => None,
                _ => Some(justify_self),
            };

            // The inputs to lay the item out with, given the stretch width available to it
            let item_inputs = |tree: &mut Tree, stretch_width: f32| LayoutInput {
                run_mode,
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Both,
                known_dimensions: block_item_known_dimensions(
                    tree,
                    item,
                    stretch_width,
                    container_inner_width,
                    container_percentage_resolution_height,
                    item_non_auto_margin,
                    children_margins_adjoin_own_edges,
                    parent_size,
                    is_stretch,
                    non_stretch_justify_self.is_some(),
                ),
                known_dimensions_are_definite: Size { width: true, height: true },
                parent_size,
                available_space: available_space.map_width(|_| AvailableSpace::Definite(stretch_width)),
                vertical_margins_are_collapsible: if item.is_in_same_bfc { Line::TRUE } else { Line::FALSE },
            };

            let margins_escape = is_collapsing_with_first_margin_set && own_margins_collapse_with_children.start;
            let forced_clearance = margins_escape && block_ctx.has_adjoining_float(item.clear);
            // The margins above the child that its own collapse with
            let strut_above = if margins_escape { block_ctx.strut.margins } else { CollapsibleMarginSet::ZERO }
                .collapse_with_set(active_collapsible_margin_set);
            // How far such margins, which are applied outside the container, move the floats down
            // against the item
            let outside = if margins_escape { block_ctx.strut.margins.resolve() } else { 0.0 };

            let mut y_margin_offset: f32 = 0.0;
            let mut item_avoids_floats = false;
            let mut item_pushed_below_float = false;

            let (stretch_width, float_avoiding_position, float_avoiding_width) = if item.is_in_same_bfc {
                let stretch_width = (container_inner_width - item_non_auto_x_margin_sum).max(0.0);
                let position = Point { x: 0.0, y: 0.0 };
                let width = 0.0;

                (stretch_width, position, width)
            } else {
                'block: {
                    // Set y_margin_offset (different bfc child)
                    if !is_collapsing_with_first_margin_set || !own_margins_collapse_with_children.start {
                        y_margin_offset =
                            active_collapsible_margin_set.collapse_with_margin(item_non_auto_margin.top).resolve();
                    };
                    let escaped = |margins: CollapsibleMarginSet| {
                        if margins_escape { margins.resolve() - outside } else { 0.0 }
                    };
                    // Floats that the margin moves too are beside the item wherever that goes.
                    let escaped_margin = if block_ctx.has_adjoining_float(Clear::Both) {
                        0.0
                    } else {
                        escaped(strut_above.collapse_with_margin(item_non_auto_margin.top))
                    };
                    let min_y = committed_y_offset + y_margin_offset + escaped_margin;
                    if margins_escape {
                        block_ctx.floats.ask_ends();
                    }

                    // In addition to the running flag, check the float context directly:
                    // floats placed by the subtree of a preceding in-flow sibling (in the same
                    // BFC) are not reflected in the flag
                    //
                    // Vellium: a float with no width takes no space, but `clear` goes below it too.
                    let clears = block_ctx.cleared_threshold(item.clear).is_some_and(|end| end > min_y);
                    if has_active_floats || clears || block_ctx.has_active_floats(min_y) {
                        let x_margins = FloatInsets::new(item_non_auto_margin.left, item_non_auto_margin.right);
                        // An auto width resolves to at least the negation of the margin sum
                        // (so that the margin box width is non-negative, per CSS2 §10.3.3)
                        let min_auto_width = -item_non_auto_x_margin_sum;

                        // Find the highest slot (at or below `min_y`) with enough horizontal space
                        // for the item's border box, which must not overlap any float
                        // The item's height isn't known until it is laid out, so only its styled
                        // (minimum) height is checked against floats below its top edge
                        let min_height = item
                            .size
                            .height
                            .maybe_clamp(item.min_size.height, item.max_size.height)
                            .or(item.min_size.height)
                            .unwrap_or(0.0)
                            .max(item.padding_border_sum.height);
                        let fits_in_slot = |slot: &BfcSlot| {
                            let width = item
                                .size
                                .width
                                .unwrap_or(slot.stretch_width.max(min_auto_width).max(0.0))
                                .maybe_clamp(item.min_size.width, item.max_size.width)
                                // The border box is never narrower than its padding and borders
                                .max(item.padding_border_sum.width);
                            !slot.crossed && (!slot.beside || width <= slot.border_width.max(0.0) + FIT_TOLERANCE)
                        };

                        // The item may be taller than its minimum height, and so extend down beside
                        // further floats that narrow the slot. Lay it out (with the same inputs as
                        // its final layout, so that it is cached) and narrow the slot to the floats
                        // beside its height until its height no longer reaches further floats. Like
                        // Gecko and Servo, only retry when the slot gets strictly narrower: slot widths
                        // come from float edges, so this terminates.
                        // Returns `None` if the item doesn't fit beside the floats at this position.
                        //
                        // Vellium: the width of an item can come from its content too.
                        let has_own_width =
                            item.is_table || item.is_compressible_replaced || item.size_style.width.is_sizing_keyword();
                        let fit_to_height = |tree: &mut Tree, block_ctx: &mut BlockContext<'_>, mut slot: BfcSlot| {
                            if slot.height == f32::INFINITY && !(has_own_width && slot.beside) {
                                return Some(slot);
                            }
                            let mut stretch_width = slot.stretch_width.max(min_auto_width).max(0.0);
                            loop {
                                let inputs = item_inputs(tree, stretch_width);
                                let Size { width, height } = tree.compute_child_layout(item.node_id, inputs).size;
                                if has_own_width && slot.beside && width > slot.border_width.max(0.0) + FIT_TOLERANCE {
                                    return None;
                                }
                                if height <= slot.height {
                                    return Some(slot);
                                }
                                slot = block_ctx.find_bfc_slot(
                                    slot.y,
                                    height.max(min_height),
                                    x_margins,
                                    direction,
                                    item.clear,
                                );
                                if !fits_in_slot(&slot) {
                                    return None;
                                }
                                let narrower_stretch_width = slot.stretch_width.max(min_auto_width).max(0.0);
                                if narrower_stretch_width >= stretch_width {
                                    return Some(slot);
                                }
                                stretch_width = narrower_stretch_width;
                            }
                        };

                        let mut slot_y = min_y;
                        let slot = loop {
                            let slot = block_ctx.find_bfc_slot(slot_y, min_height, x_margins, direction, item.clear);
                            let Some(next) = slot.next else { break slot };
                            if fits_in_slot(&slot) {
                                if let Some(slot) = fit_to_height(tree, block_ctx, slot) {
                                    break slot;
                                }
                            }
                            slot_y = next;
                        };

                        // If the item had to move down to avoid floats then it "separates from the
                        // float": similarly to clearance, its top margin no longer collapses with
                        // the parent's margins.
                        //
                        // Vellium: one that `clear` moves down keeps its margin with those of the
                        // parent, unless they would move the float too.
                        let cleared_y = block_ctx.cleared_threshold(item.clear).unwrap_or(min_y).max(min_y);
                        let y = if slot.y > cleared_y || forced_clearance {
                            item_pushed_below_float = true;
                            slot.y - escaped(strut_above)
                        } else {
                            slot.y - escaped_margin
                        };

                        has_active_floats = slot.next.is_some();
                        item_avoids_floats = true;
                        let stretch_width = slot.stretch_width.max(min_auto_width).max(0.0);
                        break 'block (stretch_width, Point { x: slot.x, y }, slot.border_width);
                    }

                    if !has_active_floats {
                        let stretch_width = (container_inner_width - item_non_auto_x_margin_sum).max(0.0);
                        break 'block (
                            stretch_width,
                            Point { x: resolved_content_box_inset.left, y: min_y - escaped_margin },
                            container_inner_width,
                        );
                    }

                    unreachable!("One of the above cases will always be hit");
                }
            };

            let inputs = item_inputs(tree, stretch_width);

            let clear_threshold = block_ctx.cleared_threshold(item.clear);
            let clear_pos = clear_threshold.unwrap_or(f32::NEG_INFINITY);

            // Vellium: the margins of a child can collapse with those of its own children, and its
            // width can come from them. So its place is only known when it is laid out, and it is
            // laid out again there if floats are near.
            let is_group = tree.is_group(item.node_id);
            let above_group = if !is_group {
                None
            } else if margins_escape {
                block_ctx.strut.above_group.map(|above| above.collapse_with_set(active_collapsible_margin_set))
            } else {
                Some(active_collapsible_margin_set)
            };
            let mut strut = Strut { margins: strut_above.collapse_with_margin(item_non_auto_margin.top), above_group };
            let mut place = {
                let width = inputs.known_dimensions.width.unwrap_or(stretch_width);
                let auto_margins = item_margin.left.is_none() as u8 + item_margin.right.is_none() as u8;
                let auto_margin = f32_max(0.0, stretch_width - width) / auto_margins.max(1) as f32;
                let y = if margins_escape { 0.0 } else { strut.margins.resolve() };
                Point {
                    x: match direction {
                        Direction::Ltr => resolved_content_box_inset.left + item_margin.left.unwrap_or(auto_margin),
                        Direction::Rtl => {
                            container_outer_width
                                - resolved_content_box_inset.right
                                - width
                                - item_margin.right.unwrap_or(auto_margin)
                        }
                    },
                    y: (committed_y_offset + y).max(clear_pos),
                }
            };
            let mut child_floats = None;
            let has_floats_inside = item.is_in_same_bfc && tree.lets_out_floats(item.node_id);
            let mut tries = 0;

            let (
                item_layout,
                top_margin_set,
                bottom_margin_set,
                resolved_margin,
                inset_offset,
                has_clearance,
                location,
            ) = loop {
                let mut item_layout = if item.is_in_same_bfc {
                    let mut child_block_ctx = block_ctx.sub_context(place, strut, has_floats_inside, is_group);
                    let output = tree.compute_block_child_layout(item.node_id, inputs, Some(&mut child_block_ctx));
                    {
                        child_floats = child_block_ctx.finish();
                    }
                    output
                } else {
                    tree.compute_child_layout(item.node_id, inputs)
                };
                item.oof_candidates = item_layout.oof_candidates.take();
                let final_size = item_layout.size;

                let top_margin_set = item_layout.top_margin.collapse_with_margin(item_margin.top.unwrap_or(0.0));
                let bottom_margin_set =
                    item_layout.bottom_margin.collapse_with_margin(item_margin.bottom.unwrap_or(0.0));

                // Expand auto margins to fill available space
                // Note: Vertical auto-margins for relatively positioned block items simply resolve to 0.
                // See: https://www.w3.org/TR/CSS21/visudet.html#abs-non-replaced-width
                let free_x_space = f32_max(0.0, stretch_width - final_size.width);
                let x_axis_auto_margin_size = {
                    let auto_margin_count = item_margin.left.is_none() as u8 + item_margin.right.is_none() as u8;
                    if auto_margin_count > 0 { free_x_space / auto_margin_count as f32 } else { 0.0 }
                };
                let resolved_margin = Rect {
                    left: item_margin.left.unwrap_or(x_axis_auto_margin_size),
                    right: item_margin.right.unwrap_or(x_axis_auto_margin_size),
                    top: item_margin.top.unwrap_or(0.0),
                    bottom: item_margin.bottom.unwrap_or(0.0),
                };

                // Resolve item inset
                let inset_offset = resolve_relative_offset(item, parent_size, direction, tree);

                // Set y_margin_offset (same bfc child)
                if item.is_in_same_bfc
                    && (!is_collapsing_with_first_margin_set || !own_margins_collapse_with_children.start)
                {
                    y_margin_offset = active_collapsible_margin_set.collapse_with_set(top_margin_set).resolve()
                } else if item_layout.margins_can_collapse_through && has_floats_inside {
                    y_margin_offset =
                        block_ctx.strut.float_offset(active_collapsible_margin_set.collapse_with_set(top_margin_set));
                }

                // Compute clearance (CSS2.2 9.5.2). Clearance is introduced if the hypothetical position of the
                // item's top border edge (the position it would have with normal margin collapsing) is not past
                // the bottom of the relevant floats. When clearance is introduced the item's border edge is
                // placed at `max(float bottom, hypothetical position)`.
                let mut has_clearance = false;
                if item.is_in_same_bfc {
                    if item.clear != Clear::None {
                        // The hypothetical position always includes the item's collapsed top margin set, even
                        // when those margins collapse with the container's own top margin (and are thus applied
                        // outside the container): in that case they still move the container (and hence the item)
                        // relative to the floats.
                        let margin = strut_above.collapse_with_set(top_margin_set).resolve() - outside;
                        let hypothetical_y = committed_y_offset + margin;
                        // Clearance is forced (regardless of the hypothetical position) if a relevant float is
                        // adjoining the margin-collapse strut that the item's top margin would collapse into:
                        // if the margins were allowed to collapse they would pull the float down with the item,
                        // so clearance is inserted to separate the two, placing the item just below the float.
                        let is_forced = forced_clearance && clear_threshold.is_some();
                        // Vellium: like in Chromium, an empty item that no height keeps from the floats counts
                        // as one with clearance, also when it is below them.
                        let is_empty =
                            item_layout.margins_can_collapse_through && block_ctx.reaches_past(item.clear, margin);
                        if is_forced || hypothetical_y < clear_pos || is_empty {
                            has_clearance = true;
                            // Clearance stops the item's top margin collapsing with preceding margins. If those
                            // preceding margins collapse with the container's own top margin they are applied
                            // outside the container (moving it down), so the item's cleared position within the
                            // container must be reduced by that amount to keep its absolute position correct.
                            let escaped_margin = if margins_escape { strut_above.resolve() - outside } else { 0.0 };
                            let y = if is_forced { clear_pos } else { clear_pos.max(hypothetical_y) };
                            y_margin_offset = y - committed_y_offset - escaped_margin;
                        }
                    }
                }

                item.computed_size = item_layout.size;
                item.can_be_collapsed_through = item_layout.margins_can_collapse_through && !has_clearance;
                item.static_position = if item.is_in_same_bfc {
                    let uncleared_y = committed_y_offset + active_collapsible_margin_set.resolve();
                    Point {
                        x: match direction {
                            Direction::Ltr => resolved_content_box_inset.left,
                            Direction::Rtl => {
                                container_outer_width - resolved_content_box_inset.right - final_size.width
                            }
                        },
                        y: uncleared_y.max(clear_pos),
                    }
                } else {
                    // TODO: handle inset and margins
                    Point {
                        x: match direction {
                            Direction::Ltr => float_avoiding_position.x,
                            Direction::Rtl => float_avoiding_position.x + float_avoiding_width - final_size.width,
                        },
                        y: float_avoiding_position.y,
                    }
                };
                let mut location = if item.is_in_same_bfc {
                    Point {
                        x: match direction {
                            Direction::Ltr => resolved_content_box_inset.left + inset_offset.x + resolved_margin.left,
                            Direction::Rtl => {
                                container_outer_width
                                    - resolved_content_box_inset.right
                                    - final_size.width
                                    - resolved_margin.right
                                    + inset_offset.x
                            }
                        },
                        y: committed_y_offset + y_margin_offset + inset_offset.y,
                    }
                } else {
                    // When the item avoids floats, its non-auto margins are already accounted for in the
                    // slot's border-box position/width (margins may overlap floats), so only the auto
                    // portion of the resolved margin is added here.
                    let (extra_margin_left, extra_margin_right) = if item_avoids_floats {
                        (
                            resolved_margin.left - item_non_auto_margin.left,
                            resolved_margin.right - item_non_auto_margin.right,
                        )
                    } else {
                        (resolved_margin.left, resolved_margin.right)
                    };

                    // TODO: handle inset and margins
                    Point {
                        x: match direction {
                            Direction::Ltr => float_avoiding_position.x + extra_margin_left + inset_offset.x,
                            Direction::Rtl => {
                                float_avoiding_position.x + float_avoiding_width - final_size.width - extra_margin_right
                                    + inset_offset.x
                            }
                        },
                        y: float_avoiding_position.y + inset_offset.y,
                    }
                };

                // Apply alignment. `justify-self` aligns the item's margin box within its alignment
                // container and takes precedence over legacy `text-align`, but auto margins (which have
                // already absorbed the free space) take precedence over `justify-self`.
                let has_auto_x_margin = item_margin.left.is_none() || item_margin.right.is_none();
                let item_outer_width = item_layout.size.width + resolved_margin.horizontal_axis_sum();
                if let (Some(justify_self), false) = (non_stretch_justify_self, has_auto_x_margin) {
                    // The alignment container is the containing block, except that a BFC-establishing
                    // box placed next to a float aligns within the space left over by the float (in
                    // which case the slot is already inset by the item's margins).
                    let (container_start, free_x_space) = if item_avoids_floats {
                        (
                            float_avoiding_position.x - resolved_margin.left,
                            float_avoiding_width - item_layout.size.width,
                        )
                    } else {
                        (resolved_content_box_inset.left, container_inner_width - item_outer_width)
                    };

                    let keyword = if matches!(justify_self.safety, AlignmentSafety::Safe) && free_x_space < 0.0 {
                        AlignItemsKeyword::Start
                    } else {
                        justify_self.keyword
                    };
                    let align_to_end = match keyword {
                        AlignItemsKeyword::Center => None,
                        AlignItemsKeyword::End | AlignItemsKeyword::FlexEnd | AlignItemsKeyword::SelfEnd => Some(true),
                        _ => Some(false),
                    };
                    let offset = match align_to_end {
                        None => free_x_space / 2.0,
                        Some(end) if end != direction.is_rtl() => free_x_space,
                        Some(_) => 0.0,
                    };
                    location.x = container_start + resolved_margin.left + inset_offset.x + offset;
                } else if non_stretch_justify_self.is_none() {
                    // Vellium: here too an item next to a float aligns within the space left over.
                    let free_x_space = if item_avoids_floats {
                        let auto_margins =
                            resolved_margin.horizontal_axis_sum() - item_non_auto_margin.horizontal_axis_sum();
                        float_avoiding_width - item_layout.size.width - auto_margins
                    } else {
                        container_inner_width - item_outer_width
                    }
                    .max(0.0);
                    match (text_align, direction) {
                        (TextAlign::Auto, _) => {
                            // Do nothing
                        }
                        (TextAlign::LegacyLeft, Direction::Ltr) => {
                            // Do nothing. Left aligned by default.
                        }
                        (TextAlign::LegacyLeft, Direction::Rtl) => location.x -= free_x_space,
                        (TextAlign::LegacyRight, Direction::Ltr) => location.x += free_x_space,
                        (TextAlign::LegacyRight, Direction::Rtl) => {
                            // Do nothing. Right aligned by default.
                        }
                        (TextAlign::LegacyCenter, Direction::Ltr) => location.x += free_x_space / 2.0,
                        (TextAlign::LegacyCenter, Direction::Rtl) => location.x -= free_x_space / 2.0,
                    }
                }

                if item.is_in_same_bfc {
                    let found = Point { x: location.x - inset_offset.x, y: location.y - inset_offset.y };
                    let known = Strut {
                        margins: if has_clearance {
                            top_margin_set
                        } else {
                            strut_above.collapse_with_set(top_margin_set)
                        },
                        above_group,
                    };
                    let is_there = (found.x - place.x).abs() < 1.0 / 128.0 && (found.y - place.y).abs() < 1.0 / 128.0;
                    if (block_ctx.has_floats() || has_floats_inside) && tries < 4 && !(is_there && known == strut) {
                        (place, strut) = (found, known);
                        tries += 1;
                        continue;
                    }
                    block_ctx.adopt(&child_floats, found, final_size.height, margins_escape);
                }
                break (
                    item_layout,
                    top_margin_set,
                    bottom_margin_set,
                    resolved_margin,
                    inset_offset,
                    has_clearance,
                    location,
                );
            };
            if !item.is_in_same_bfc {
                let y = location.y - inset_offset.y;
                block_ctx.floats.ask(y, y + item_layout.size.height);
            }

            // A block container's first baseline is the first baseline of its first in-flow child
            // that has one. The child's relative offset does not affect it.
            if first_baseline.is_none() {
                let child_baseline =
                    child_first_baseline(item_layout.baselines.first, item_layout.size.height, item.overflow.y);
                first_baseline = child_baseline.map(|baseline| location.y - inset_offset.y + baseline);
            }

            // Used auto margins include float-avoidance offsets, unlike the alignment margins above.
            let resolved_margin = {
                let mut margin = resolved_margin;
                if item_avoids_floats {
                    if item_margin.left.is_none() {
                        margin.left += float_avoiding_position.x - resolved_content_box_inset.left;
                    }
                    if item_margin.right.is_none() {
                        margin.right += container_outer_width
                            - resolved_content_box_inset.right
                            - float_avoiding_position.x
                            - float_avoiding_width;
                    }
                }
                margin
            };

            // Defer `set_unrounded_layout` to the post-loop pass in `compute_inner` so that
            // `align-content` can shift `location.y` before the layout is committed to the tree.
            item.final_layout = Some(Layout {
                order: item.order,
                size: item_layout.size,
                #[cfg(feature = "content_size")]
                scrollable_overflow_rect: item_layout.scrollable_overflow_rect,
                scrollbar_size,
                location,
                padding: item.padding,
                border: item.border,
                margin: resolved_margin,
            });

            #[cfg(feature = "content_size")]
            {
                let contribution_location = Point {
                    x: location.x - resolved_content_box_inset.left + resolved_padding.left,
                    y: location.y - resolved_border.top,
                };
                inflow_overflow_rect = inflow_overflow_rect.union(compute_scrollable_overflow_contribution(
                    contribution_location,
                    item_layout.size,
                    item_layout.scrollable_overflow_rect.rect(),
                    item.border,
                    item.overflow,
                    item.contain,
                    &overflow_container,
                    resolved_margin.map(|value| value.min(0.0)),
                ));
            }

            // Update first_child_top_margin_set
            //
            // The top margin of an item with clearance does not collapse with the container's top margin,
            // so clearance terminates collapsing without contributing the item's own margins.
            if is_collapsing_with_first_margin_set && item_pushed_below_float {
                // The item's top margin "separated from the float" and must not
                // propagate to the parent
                is_collapsing_with_first_margin_set = false;
            }
            if is_collapsing_with_first_margin_set && has_clearance {
                is_collapsing_with_first_margin_set = false;
            } else if is_collapsing_with_first_margin_set {
                if item.can_be_collapsed_through {
                    first_child_top_margin_set = first_child_top_margin_set
                        .collapse_with_set(top_margin_set)
                        .collapse_with_set(bottom_margin_set);
                } else {
                    first_child_top_margin_set = first_child_top_margin_set.collapse_with_set(top_margin_set);
                    is_collapsing_with_first_margin_set = false;
                }
            }

            // Update active_collapsible_margin_set
            if item.can_be_collapsed_through {
                active_collapsible_margin_set = active_collapsible_margin_set
                    .collapse_with_set(top_margin_set)
                    .collapse_with_set(bottom_margin_set);
                // Vellium: an out-of-flow box comes after both of its margins. Those that go out of the
                // container move that too.
                let escapes = is_collapsing_with_first_margin_set && own_margins_collapse_with_children.start;
                let margins = if escapes { 0.0 } else { active_collapsible_margin_set.resolve() };
                y_offset_for_absolute = committed_y_offset + margins;
            } else {
                committed_y_offset = location.y - inset_offset.y + item_layout.size.height;
                // A self-collapsing item with clearance is not collapsed through (its margins do not collapse
                // with margins of preceding siblings), but its top and bottom margins still collapse with each
                // other and with the margins of following siblings.
                if has_clearance && item_layout.margins_can_collapse_through {
                    // The element's border edge stays at the cleared position, but its collapsed margin
                    // extends below it: the border edge sits `top margin` inside the collapsed margin, so
                    // following content is offset by `collapsed margin - top margin` from the border edge.
                    committed_y_offset -= top_margin_set.resolve();
                    active_collapsible_margin_set = top_margin_set.collapse_with_set(bottom_margin_set);
                    active_margin_set_has_clearance = true;
                } else {
                    active_collapsible_margin_set = bottom_margin_set;
                    active_margin_set_has_clearance = false;
                }
                y_offset_for_absolute = committed_y_offset + active_collapsible_margin_set.resolve();
                // Committing in-flow content resolves the position of the current margin-collapse strut,
                // so floats placed before this point no longer force clearance
                block_ctx.commit_strut();
            }
        }
    }

    // The margins of a self-collapsing element with clearance do not collapse with the bottom
    // margin of the parent block: they extend the parent's content height instead of escaping it
    let last_child_bottom_margin_set =
        if active_margin_set_has_clearance { CollapsibleMarginSet::ZERO } else { active_collapsible_margin_set };
    let bottom_y_margin_offset = if active_margin_set_has_clearance {
        active_collapsible_margin_set.resolve()
    } else if own_margins_collapse_with_children.end
        || (is_collapsing_with_first_margin_set && own_margins_collapse_with_children.start)
    {
        0.0
    } else {
        last_child_bottom_margin_set.resolve()
    };

    committed_y_offset += resolved_content_box_inset.bottom + bottom_y_margin_offset;
    let content_height = f32_max(0.0, committed_y_offset);
    (inflow_overflow_rect, content_height, first_child_top_margin_set, last_child_bottom_margin_set, first_baseline)
}
