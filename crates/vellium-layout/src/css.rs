// SPDX-License-Identifier: MIT
//! Conversion functions from Stylo computed style types to Taffy equivalents

use std::borrow::Cow;

use style::properties::LonghandId;
use style_traits::ToCss as _;

/// Private module of type aliases so we can refer to stylo types with nicer names
pub(crate) mod stylo {
    pub(crate) use style::Atom;
    pub(crate) use style::properties::ComputedValues;
    pub(crate) use style::properties::generated::longhands::box_sizing::computed_value::T as BoxSizing;
    pub(crate) use style::properties::generated::longhands::direction::computed_value::T as Direction;
    pub(crate) use style::properties::longhands::aspect_ratio::computed_value::T as AspectRatio;
    pub(crate) use style::properties::longhands::position::computed_value::T as Position;
    pub(crate) use style::values::computed::CSSPixelLength;
    pub(crate) use style::values::computed::length_percentage::Unpacked as UnpackedLengthPercentage;
    pub(crate) use style::values::computed::{
        BorderSideWidth, Contain, LengthPercentage, Percentage,
    };
    pub(crate) use style::values::generics::NonNegative;
    pub(crate) use style::values::generics::length::{
        GenericLengthPercentageOrNormal, GenericMargin, GenericMaxSize, GenericSize,
    };
    pub(crate) use style::values::generics::position::{Inset as GenericInset, PreferredRatio};
    pub(crate) use style::values::specified::align::{AlignFlags, ContentDistribution};
    pub(crate) use style::values::specified::border::BorderStyle;
    pub(crate) use style::values::specified::box_::{
        BoxOrient, Clear, Display, DisplayInside, DisplayOutside, Float, Overflow,
    };
    pub(crate) use style::values::specified::position::GridTemplateAreas;
    pub(crate) use style::values::specified::position::NamedArea;
    pub(crate) type MarginVal = GenericMargin<LengthPercentage>;
    pub(crate) type InsetVal = GenericInset<Percentage, LengthPercentage>;
    pub(crate) type Size = GenericSize<NonNegative<LengthPercentage>>;
    pub(crate) type MaxSize = GenericMaxSize<NonNegative<LengthPercentage>>;

    pub(crate) type Gap = GenericLengthPercentageOrNormal<NonNegative<LengthPercentage>>;

    pub(crate) use style::{
        computed_values::{flex_direction::T as FlexDirection, flex_wrap::T as FlexWrap},
        values::generics::flex::GenericFlexBasis,
    };
    pub(crate) type FlexBasis = GenericFlexBasis<Size>;

    pub(crate) use style::values::computed::text::TextAlign;
    pub(crate) use style::{
        computed_values::grid_auto_flow::T as GridAutoFlow,
        values::{
            computed::{GridLine, GridTemplateComponent},
            generics::grid::{
                LineNameListValue, RepeatCount, TrackBreadth, TrackListValue, TrackSize,
            },
            specified::GenericGridTemplateComponent,
        },
    };
}

use stylo::Atom;
use taffy::style_helpers::*;
use taffy::{CalcHandle, Dimension, LengthPercentage, LengthPercentageAuto};

fn box_sizing(input: stylo::BoxSizing) -> taffy::BoxSizing {
    match input {
        stylo::BoxSizing::BorderBox => taffy::BoxSizing::BorderBox,
        stylo::BoxSizing::ContentBox => taffy::BoxSizing::ContentBox,
    }
}

fn position(input: stylo::Position) -> taffy::Position {
    match input {
        stylo::Position::Static => taffy::Position::Static,
        stylo::Position::Relative => taffy::Position::Relative,
        stylo::Position::Absolute => taffy::Position::Absolute,
        stylo::Position::Fixed => taffy::Position::Fixed,
        stylo::Position::Sticky => taffy::Position::Sticky,
    }
}

/// Whether a box is a table row or row group, to which containment and
/// `overflow` do not apply.
pub(crate) fn is_table_part(display: stylo::Display) -> bool {
    matches!(
        display.inside(),
        stylo::DisplayInside::TableRow
            | stylo::DisplayInside::TableRowGroup
            | stylo::DisplayInside::TableHeaderGroup
            | stylo::DisplayInside::TableFooterGroup
    )
}

fn establishes_fixed_containing_block(style: &stylo::ComputedValues) -> bool {
    use style::values::computed::{
        Perspective, Rotate, Scale, Translate, transform::TransformStyle,
    };
    use style::values::specified::box_::{Contain, WillChangeBits};

    let box_style = style.get_box();
    if !box_style.transform.0.is_empty()
        || box_style.transform_style == TransformStyle::Preserve3d
        || !matches!(box_style.translate, Translate::None)
        || !matches!(box_style.rotate, Rotate::None)
        || !matches!(box_style.scale, Scale::None)
        || !matches!(box_style.perspective, Perspective::None)
    {
        return true;
    }
    if box_style.will_change.bits.intersects(
        WillChangeBits::TRANSFORM
            | WillChangeBits::PERSPECTIVE
            | WillChangeBits::FIXPOS_CB_NON_SVG
            | WillChangeBits::CONTAIN,
    ) {
        return true;
    }
    if !is_table_part(box_style.display)
        && box_style
            .contain
            .intersects(Contain::LAYOUT | Contain::PAINT)
    {
        return true;
    }

    let effects = style.get_effects();
    !effects.filter.0.is_empty() || !effects.backdrop_filter.0.is_empty()
}

fn establishes_absolute_containing_block(style: &stylo::ComputedValues) -> bool {
    use style::values::specified::box_::WillChangeBits;

    style
        .get_box()
        .will_change
        .bits
        .intersects(WillChangeBits::POSITION)
}

pub(crate) fn containing_block_claims(
    style: &stylo::ComputedValues,
) -> taffy::ContainingBlockClaims {
    let is_positioned = style.get_box().position != stylo::Position::Static;
    let fixed = establishes_fixed_containing_block(style);
    taffy::ContainingBlockClaims {
        absolute: is_positioned || fixed || establishes_absolute_containing_block(style),
        fixed,
    }
}

pub(crate) fn overflow(input: stylo::Overflow) -> taffy::Overflow {
    match input {
        stylo::Overflow::Visible => taffy::Overflow::Visible,
        stylo::Overflow::Clip => taffy::Overflow::Clip,
        stylo::Overflow::Hidden => taffy::Overflow::Hidden,
        stylo::Overflow::Scroll => taffy::Overflow::Scroll,
        stylo::Overflow::Auto => taffy::Overflow::Scroll,
    }
}

fn contain(input: stylo::Contain, display: stylo::Display) -> taffy::Contain {
    // Layout and paint containment do not apply to non-atomic inline-level boxes
    // (https://drafts.csswg.org/css-contain-1/#containment-layout)
    if display.outside() == stylo::DisplayOutside::Inline
        && display.inside() == stylo::DisplayInside::Flow
    {
        return taffy::Contain::NONE;
    }
    let mut result = taffy::Contain::NONE;
    if input.contains(stylo::Contain::LAYOUT) {
        result |= taffy::Contain::LAYOUT;
    }
    if input.contains(stylo::Contain::PAINT) {
        result |= taffy::Contain::PAINT;
    }
    result
}

/// The containment of a box, with the style and size containment of a size
/// container.
pub(crate) fn effective_contain(style: &stylo::ComputedValues) -> stylo::Contain {
    use style::values::specified::box_::ContainerType;

    let box_style = style.get_box();
    let mut contain = box_style.contain;
    if box_style.container_type.intersects(ContainerType::SIZE) {
        contain |= stylo::Contain::STYLE | stylo::Contain::SIZE;
    } else if box_style
        .container_type
        .intersects(ContainerType::INLINE_SIZE)
    {
        contain |= stylo::Contain::STYLE | stylo::Contain::INLINE_SIZE;
    }
    contain
}

/// Whether a box answers size queries. As in Chromium, inline boxes, tables and
/// the parts of tables do not.
pub(crate) fn is_size_container(style: &stylo::ComputedValues) -> bool {
    let box_style = style.get_box();
    let display = box_style.display;
    let inside = display.inside();
    box_style.container_type.is_size_container_type()
        && display.outside() != stylo::DisplayOutside::InternalTable
        && !(display.outside() == stylo::DisplayOutside::Inline
            && inside == stylo::DisplayInside::Flow)
        && !matches!(
            inside,
            stylo::DisplayInside::Table
                | stylo::DisplayInside::None
                | stylo::DisplayInside::Contents
        )
}

/// The axes in which size containment sizes the box as if it were empty:
/// `[inline, block]`. Like layout and paint containment it skips non-atomic
/// inline boxes, and it skips internal table boxes too
/// (<https://drafts.csswg.org/css-contain-2/#containment-size>).
pub(crate) fn size_containment(style: &stylo::ComputedValues) -> [bool; 2] {
    let display = style.get_box().display;
    if display.outside() == stylo::DisplayOutside::InternalTable
        || (display.outside() == stylo::DisplayOutside::Inline
            && display.inside() == stylo::DisplayInside::Flow)
    {
        return [false; 2];
    }
    size_containment_of_atom(style)
}

/// The same for a replaced element or a form control, which is atomic whatever
/// its `display`.
pub(crate) fn size_containment_of_atom(style: &stylo::ComputedValues) -> [bool; 2] {
    let contain = effective_contain(style);
    let size = contain.contains(stylo::Contain::SIZE);
    [size || contain.contains(stylo::Contain::INLINE_SIZE), size]
}

/// The size that `contain-intrinsic-size` gives the contents of a box with size
/// containment. `auto` is for contents that are skipped, which none are.
pub(crate) fn size_of_contained(style: &stylo::ComputedValues) -> taffy::Size<Option<f32>> {
    use style::values::computed::ContainIntrinsicSize as Contained;
    let position = style.get_position();
    let length = |size: &Contained| match size {
        Contained::None | Contained::AutoNone => None,
        Contained::Length(length) | Contained::AutoLength(length) => {
            Some(taffy::in_64ths(length.px()))
        }
    };
    taffy::Size {
        width: length(&position.contain_intrinsic_width),
        height: length(&position.contain_intrinsic_height),
    }
}

/// Whether paint containment clips the box's contents to its padding box,
/// as `overflow: clip` does.
pub(crate) fn paint_containment(style: &stylo::ComputedValues) -> bool {
    let box_style = style.get_box();
    contain(box_style.contain, box_style.display).contains(taffy::Contain::PAINT)
}

/// Whether the width of a box is a part of the width around it.
pub(crate) fn takes_part_of_width(style: &taffy::Style<style::Atom>) -> bool {
    use taffy::style::ExpandedDimension;
    !matches!(
        style.size.width.expand(),
        ExpandedDimension::Length(_) | ExpandedDimension::Auto
    )
}

/// Which side a box floats to in a block, in which text goes from right to left
/// if `rtl`.
pub(crate) fn float(input: stylo::Float, rtl: bool) -> taffy::Float {
    match (input, rtl) {
        (stylo::Float::None, _) => taffy::Float::None,
        (stylo::Float::Left, _)
        | (stylo::Float::InlineStart, false)
        | (stylo::Float::InlineEnd, true) => taffy::Float::Left,
        (stylo::Float::Right, _)
        | (stylo::Float::InlineStart, true)
        | (stylo::Float::InlineEnd, false) => taffy::Float::Right,
    }
}

/// The floats that a box in such a block goes below.
pub(crate) fn clear(input: stylo::Clear, rtl: bool) -> taffy::Clear {
    match (input, rtl) {
        (stylo::Clear::None, _) => taffy::Clear::None,
        (stylo::Clear::Both, _) => taffy::Clear::Both,
        (stylo::Clear::Left, _)
        | (stylo::Clear::InlineStart, false)
        | (stylo::Clear::InlineEnd, true) => taffy::Clear::Left,
        (stylo::Clear::Right, _)
        | (stylo::Clear::InlineStart, true)
        | (stylo::Clear::InlineEnd, false) => taffy::Clear::Right,
    }
}

fn direction(input: stylo::Direction) -> taffy::Direction {
    match input {
        stylo::Direction::Ltr => taffy::Direction::Ltr,
        stylo::Direction::Rtl => taffy::Direction::Rtl,
    }
}

fn aspect_ratio(input: stylo::AspectRatio) -> Option<f32> {
    match input.ratio {
        // A degenerate ratio (either side zero) behaves as `auto`:
        // <https://drafts.csswg.org/css-sizing-4/#aspect-ratio>
        stylo::PreferredRatio::Ratio(val) if !val.is_degenerate() => Some(val.0.0 / val.1.0),
        _ => None,
    }
}

fn content_alignment(
    input: stylo::ContentDistribution,
    display: stylo::Display,
) -> taffy::AlignContent {
    let primary = input.primary();
    let mut align = match primary.value() {
        stylo::AlignFlags::NORMAL => return taffy::AlignContent::NORMAL,
        stylo::AlignFlags::AUTO => return taffy::AlignContent::NORMAL,
        stylo::AlignFlags::START => taffy::AlignContent::START,
        stylo::AlignFlags::END => taffy::AlignContent::END,
        stylo::AlignFlags::LEFT => taffy::AlignContent::START,
        stylo::AlignFlags::RIGHT => taffy::AlignContent::END,
        stylo::AlignFlags::FLEX_START => taffy::AlignContent::FLEX_START,
        stylo::AlignFlags::STRETCH => taffy::AlignContent::STRETCH,
        stylo::AlignFlags::FLEX_END => taffy::AlignContent::FLEX_END,
        stylo::AlignFlags::CENTER => taffy::AlignContent::CENTER,
        stylo::AlignFlags::SPACE_BETWEEN => taffy::AlignContent::SPACE_BETWEEN,
        stylo::AlignFlags::SPACE_AROUND => taffy::AlignContent::SPACE_AROUND,
        stylo::AlignFlags::SPACE_EVENLY => taffy::AlignContent::SPACE_EVENLY,
        // Baseline content-alignment is not supported: it falls back to start/end
        // (<https://www.w3.org/TR/css-align-3/#baseline-align-self>)
        stylo::AlignFlags::BASELINE => taffy::AlignContent::START,
        stylo::AlignFlags::LAST_BASELINE => taffy::AlignContent::END,
        // Should never be hit. But no real reason to panic here.
        _ => return taffy::AlignContent::NORMAL,
    };
    let is_block_container = matches!(
        display.inside(),
        stylo::DisplayInside::Flow
            | stylo::DisplayInside::FlowRoot
            | stylo::DisplayInside::TableCell
    );
    let safe = primary.flags().contains(stylo::AlignFlags::SAFE)
        || (is_block_container && !primary.flags().contains(stylo::AlignFlags::UNSAFE));
    if safe {
        align.safety = taffy::AlignmentSafety::Safe;
    }
    align
}

fn justify_content(
    input: stylo::ContentDistribution,
    flex_direction: stylo::FlexDirection,
    direction: stylo::Direction,
    display: stylo::Display,
) -> taffy::AlignContent {
    let is_row = matches!(
        flex_direction,
        stylo::FlexDirection::Row | stylo::FlexDirection::RowReverse
    );
    let is_rtl = matches!(direction, stylo::Direction::Rtl);
    justify_content_in(input, is_row.then_some(is_rtl), display)
}

fn justify_content_in(
    input: stylo::ContentDistribution,
    left_is_end: Option<bool>,
    display: stylo::Display,
) -> taffy::AlignContent {
    let primary = input.primary();
    let is_right = match primary.value() {
        stylo::AlignFlags::LEFT => false,
        stylo::AlignFlags::RIGHT => true,
        _ => return self::content_alignment(input, display),
    };
    let mut align = match left_is_end {
        Some(left_is_end) if is_right != left_is_end => taffy::AlignContent::END,
        _ => taffy::AlignContent::START,
    };
    if primary.flags().contains(stylo::AlignFlags::SAFE) {
        align.safety = taffy::AlignmentSafety::Safe;
    }
    align
}

pub(crate) fn item_alignment(
    input: stylo::AlignFlags,
    is_horiz_rtl: bool,
) -> Option<taffy::AlignItems> {
    let mut align = match input.value() {
        stylo::AlignFlags::AUTO => return None,
        stylo::AlignFlags::NORMAL => return Some(taffy::AlignItems::NORMAL),
        stylo::AlignFlags::STRETCH => taffy::AlignItems::STRETCH,
        stylo::AlignFlags::FLEX_START => taffy::AlignItems::FLEX_START,
        stylo::AlignFlags::FLEX_END => taffy::AlignItems::FLEX_END,
        stylo::AlignFlags::SELF_START => taffy::AlignItems::SELF_START,
        stylo::AlignFlags::SELF_END => taffy::AlignItems::SELF_END,
        stylo::AlignFlags::START => taffy::AlignItems::START,
        stylo::AlignFlags::END => taffy::AlignItems::END,
        stylo::AlignFlags::LEFT if is_horiz_rtl => taffy::AlignItems::END,
        stylo::AlignFlags::LEFT => taffy::AlignItems::START,
        stylo::AlignFlags::RIGHT if is_horiz_rtl => taffy::AlignItems::START,
        stylo::AlignFlags::RIGHT => taffy::AlignItems::END,
        // Without an anchor it is centered in its container.
        stylo::AlignFlags::CENTER | stylo::AlignFlags::ANCHOR_CENTER => taffy::AlignItems::CENTER,
        stylo::AlignFlags::BASELINE => taffy::AlignItems::BASELINE,
        // Taffy does not support last-baseline alignment, so map it to its
        // fallback alignment of `self-end` (https://www.w3.org/TR/css-align-3/#baseline-values)
        stylo::AlignFlags::LAST_BASELINE => taffy::AlignItems::END,
        // Should never be hit. But no real reason to panic here.
        _ => return None,
    };
    if input.flags().contains(stylo::AlignFlags::SAFE) {
        align.safety = taffy::AlignmentSafety::Safe;
    } else if input.flags().contains(stylo::AlignFlags::UNSAFE) {
        align.safety = taffy::AlignmentSafety::Unsafe;
    }
    Some(align)
}

/// The length of a size, which is the fallback of an anchor function.
pub(crate) fn length_of_size(size: &stylo::Size) -> Option<Cow<'_, stylo::LengthPercentage>> {
    match size {
        stylo::Size::LengthPercentage(value) => Some(Cow::Borrowed(&value.0)),
        stylo::Size::AnchorSizeFunction(function) => length_of_size(function.fallback.as_ref()?),
        stylo::Size::AnchorContainingCalcFunction(value) => without_anchors(&value.0),
        _ => None,
    }
}

pub(crate) fn length_of_max(size: &stylo::MaxSize) -> Option<Cow<'_, stylo::LengthPercentage>> {
    match size {
        stylo::MaxSize::LengthPercentage(value) => Some(Cow::Borrowed(&value.0)),
        stylo::MaxSize::AnchorSizeFunction(function) => length_of_max(function.fallback.as_ref()?),
        stylo::MaxSize::AnchorContainingCalcFunction(value) => without_anchors(&value.0),
        _ => None,
    }
}

/// The length of an inset of a box in the flow, which has no anchors.
pub(crate) fn length_of_inset(inset: &stylo::InsetVal) -> Option<Cow<'_, stylo::LengthPercentage>> {
    match inset {
        stylo::InsetVal::LengthPercentage(value) => Some(Cow::Borrowed(value)),
        stylo::InsetVal::Auto => None,
        stylo::InsetVal::AnchorFunction(function) => length_of_inset(function.fallback.as_ref()?),
        stylo::InsetVal::AnchorSizeFunction(function) => {
            length_of_inset(function.fallback.as_ref()?)
        }
        stylo::InsetVal::AnchorContainingCalcFunction(value) => without_anchors(value),
    }
}

/// The computed value of a property with an anchor function on an element that
/// has no box, and `None` for one without such a function.
pub(crate) fn without_box(css: &stylo::ComputedValues, property: LonghandId) -> Option<String> {
    use LonghandId as P;
    use stylo::{InsetVal as Inset, MarginVal as Margin, MaxSize as Max, Size};
    let pos = css.get_position();
    let margin = css.get_margin();
    let (length, initial) = match property {
        P::Top | P::Right | P::Bottom | P::Left => {
            let value = match property {
                P::Top => &pos.top,
                P::Right => &pos.right,
                P::Bottom => &pos.bottom,
                _ => &pos.left,
            };
            if matches!(value, Inset::LengthPercentage(_) | Inset::Auto) {
                return None;
            }
            (length_of_inset(value), "auto")
        }
        P::Width | P::Height | P::MinWidth | P::MinHeight => {
            let value = match property {
                P::Width => &pos.width,
                P::Height => &pos.height,
                P::MinWidth => &pos.min_width,
                _ => &pos.min_height,
            };
            let (Size::AnchorSizeFunction(_) | Size::AnchorContainingCalcFunction(_)) = value
            else {
                return None;
            };
            (length_of_size(value), "auto")
        }
        P::MaxWidth | P::MaxHeight => {
            let value = match property {
                P::MaxWidth => &pos.max_width,
                _ => &pos.max_height,
            };
            let (Max::AnchorSizeFunction(_) | Max::AnchorContainingCalcFunction(_)) = value else {
                return None;
            };
            (length_of_max(value), "none")
        }
        P::MarginTop | P::MarginRight | P::MarginBottom | P::MarginLeft => {
            let value = match property {
                P::MarginTop => &margin.margin_top,
                P::MarginRight => &margin.margin_right,
                P::MarginBottom => &margin.margin_bottom,
                _ => &margin.margin_left,
            };
            if matches!(value, Margin::LengthPercentage(_) | Margin::Auto) {
                return None;
            }
            (length_of_margin(value), "0px")
        }
        _ => return None,
    };
    Some(length.map_or_else(|| initial.into(), |length| length.to_css_string()))
}

/// The length of a margin without any anchor.
fn length_of_margin(margin: &stylo::MarginVal) -> Option<Cow<'_, stylo::LengthPercentage>> {
    match margin {
        stylo::MarginVal::LengthPercentage(value) => Some(Cow::Borrowed(value)),
        stylo::MarginVal::Auto => None,
        stylo::MarginVal::AnchorSizeFunction(function) => {
            length_of_margin(function.fallback.as_ref()?)
        }
        stylo::MarginVal::AnchorContainingCalcFunction(value) => without_anchors(value),
    }
}

/// A `calc()` with anchor functions as it is without any anchor, which is so for
/// all boxes in the flow. An anchored box gets its lengths later.
fn without_anchors(value: &stylo::LengthPercentage) -> Option<Cow<'_, stylo::LengthPercentage>> {
    let stylo::UnpackedLengthPercentage::Calc(calc) = value.unpack() else {
        return None;
    };
    calc.resolve_anchors(&mut |_| None).ok().map(Cow::Owned)
}

fn default_item_alignment(input: stylo::AlignFlags, is_horiz_rtl: bool) -> taffy::AlignItems {
    item_alignment(input, is_horiz_rtl).unwrap_or(taffy::AlignItems::NORMAL)
}

fn text_align(input: stylo::TextAlign) -> taffy::TextAlign {
    match input {
        stylo::TextAlign::MozLeft => taffy::TextAlign::LegacyLeft,
        stylo::TextAlign::MozRight => taffy::TextAlign::LegacyRight,
        stylo::TextAlign::MozCenter => taffy::TextAlign::LegacyCenter,
        _ => taffy::TextAlign::Auto,
    }
}

fn flex_direction(input: stylo::FlexDirection) -> taffy::FlexDirection {
    match input {
        stylo::FlexDirection::Row => taffy::FlexDirection::Row,
        stylo::FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
        stylo::FlexDirection::Column => taffy::FlexDirection::Column,
        stylo::FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
    }
}

fn flex_wrap(input: stylo::FlexWrap) -> taffy::FlexWrap {
    if input.contains(stylo::FlexWrap::BALANCE) {
        if input.contains(stylo::FlexWrap::WRAP_REVERSE) {
            taffy::FlexWrap::BalanceReverse
        } else {
            taffy::FlexWrap::Balance
        }
    } else if input.contains(stylo::FlexWrap::WRAP_REVERSE) {
        taffy::FlexWrap::WrapReverse
    } else if input.contains(stylo::FlexWrap::WRAP) {
        taffy::FlexWrap::Wrap
    } else {
        taffy::FlexWrap::NoWrap
    }
}

fn grid_auto_flow(input: stylo::GridAutoFlow) -> taffy::GridAutoFlow {
    let is_row = input.contains(stylo::GridAutoFlow::ROW);
    let is_dense = input.contains(stylo::GridAutoFlow::DENSE);

    match (is_row, is_dense) {
        (true, false) => taffy::GridAutoFlow::Row,
        (true, true) => taffy::GridAutoFlow::RowDense,
        (false, false) => taffy::GridAutoFlow::Column,
        (false, true) => taffy::GridAutoFlow::ColumnDense,
    }
}

fn grid_line(input: &stylo::GridLine) -> taffy::GridPlacement<Atom> {
    if input.is_auto() {
        taffy::GridPlacement::Auto
    } else if input.is_span {
        if !input.ident.0.as_str().is_empty() {
            taffy::GridPlacement::NamedSpan(input.ident.0.clone(), saturating_u16(input.line_num))
        } else {
            taffy::GridPlacement::Span(saturating_u16(input.line_num))
        }
    } else if !input.ident.0.as_str().is_empty() {
        taffy::GridPlacement::NamedLine(input.ident.0.clone(), saturating_i16(input.line_num))
    } else if input.line_num != 0 {
        taffy::style_helpers::line(saturating_i16(input.line_num))
    } else {
        taffy::GridPlacement::Auto
    }
}

fn track_repeat(input: stylo::RepeatCount<i32>) -> taffy::RepetitionCount {
    match input {
        stylo::RepeatCount::Number(val) => taffy::RepetitionCount::Count(saturating_u16(val)),
        stylo::RepeatCount::AutoFill => taffy::RepetitionCount::AutoFill,
        stylo::RepeatCount::AutoFit => taffy::RepetitionCount::AutoFit,
    }
}

fn grid_template_area(input: &stylo::NamedArea) -> taffy::GridTemplateArea<Atom> {
    taffy::GridTemplateArea {
        name: input.name.clone(),
        row_start: saturating_u16(input.rows.start as i32),
        row_end: saturating_u16(input.rows.end as i32),
        column_start: saturating_u16(input.columns.start as i32),
        column_end: saturating_u16(input.columns.end as i32),
    }
}

/// Whether a grid in a grid can have its tracks. One whose content is laid out on
/// its own cannot.
fn is_subgrid(css: &stylo::ComputedValues, display: stylo::Display) -> bool {
    display.inside() == stylo::DisplayInside::Grid
        && !position(css.get_box().position).is_out_of_flow()
        && !effective_contain(css).intersects(stylo::Contain::LAYOUT | stylo::Contain::PAINT)
        && !is_size_container(css)
}

/// The names in `subgrid <line-name-list>`, as many as a grid can have lines.
fn subgrid_line_names(
    component: &stylo::GridTemplateComponent,
) -> Option<taffy::SubgridLineNames<Atom>> {
    use stylo::LineNameListValue as Value;
    const MOST: usize = 10_001;
    let stylo::GenericGridTemplateComponent::Subgrid(list) = component else {
        return None;
    };
    let line = |names: &style::OwnedSlice<style::values::CustomIdent>| -> Vec<Atom> {
        names.iter().map(|name| name.0.clone()).collect()
    };
    let mut before = Vec::new();
    let mut repeated = None;
    for value in list.line_names.iter() {
        match value {
            Value::LineNames(names) => before.push(line(names)),
            Value::Repeat(repeat) => {
                let lines: Vec<_> = repeat.line_names.iter().map(line).collect();
                match repeat.count {
                    stylo::RepeatCount::Number(count) => {
                        let count = usize::try_from(count)
                            .unwrap_or(0)
                            .saturating_mul(lines.len());
                        before.extend(lines.into_iter().cycle().take(count.min(MOST)));
                    }
                    _ => repeated = Some((before.len(), lines)),
                }
            }
        }
    }
    let (at, repeated) = repeated.unwrap_or((before.len(), Vec::new()));
    let after = before.split_off(at);
    Some(taffy::SubgridLineNames {
        before,
        repeated,
        after,
    })
}

fn saturating_u16(value: i32) -> u16 {
    value.clamp(0, i32::from(u16::MAX)) as u16
}

fn saturating_i16(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Calcs(Vec<Calc>);

#[derive(Clone, Debug)]
struct Calc {
    length: stylo::LengthPercentage,
    /// Comes off the length.
    inset: f32,
    /// Holds what is left between two widths.
    within: Option<[f32; 2]>,
}

impl Calcs {
    fn insert(&mut self, value: &stylo::LengthPercentage) -> CalcHandle {
        self.insert_adjusted(value, 0.0, None)
    }

    /// The space there is less `inset`, held between two lengths.
    pub(crate) fn fit(&mut self, inset: f32, within: [f32; 2]) -> LengthPercentage {
        let space = stylo::LengthPercentage::new_percent(stylo::Percentage(1.0));
        LengthPercentage::calc(self.insert_adjusted(&space, inset, Some(within)))
    }

    fn insert_adjusted(
        &mut self,
        value: &stylo::LengthPercentage,
        inset: f32,
        within: Option<[f32; 2]>,
    ) -> CalcHandle {
        // Boxes keep their handles for as long as they live, so equal lengths
        // share an entry. A document has few different ones.
        let index = self
            .0
            .iter()
            .position(|calc| calc.inset == inset && calc.within == within && calc.length == *value)
            .unwrap_or_else(|| {
                self.0.push(Calc {
                    length: value.clone(),
                    inset,
                    within,
                });
                self.0.len() - 1
            });
        // CompactLength reserves the low three bits. This handle is a table
        // index, and neither the tree nor the resolver dereferences it.
        CalcHandle::from_bits((index as u64 + 1) << 3)
    }

    /// Whether lengths of boxes that are gone take up most of the table.
    pub(crate) fn is_crowded(&self) -> bool {
        self.0.len() > 4096
    }

    pub(crate) fn resolve(&self, handle: CalcHandle, basis: f32) -> f32 {
        let index = (handle.to_bits() >> 3) as usize - 1;
        let calc = &self.0[index];
        let length = calc.length.resolve(stylo::CSSPixelLength::new(basis)).px() - calc.inset;
        let length = taffy::in_64ths(length);
        match calc.within {
            Some([least, most]) => length.min(most).max(least),
            None => length,
        }
    }

    /// A synthetic layout edge consumes part of a specified content-box size.
    /// Resolve percentages against the original containing block before subtracting it.
    pub(crate) fn inset_length(
        &mut self,
        value: &stylo::LengthPercentage,
        gutter: f32,
    ) -> LengthPercentage {
        if gutter == 0.0 {
            return self.length(value);
        }
        match value.unpack() {
            stylo::UnpackedLengthPercentage::Length(px) => {
                LengthPercentage::length(px.px() - gutter)
            }
            _ => LengthPercentage::calc(self.insert_adjusted(value, gutter, None)),
        }
    }

    fn length(&mut self, value: &stylo::LengthPercentage) -> LengthPercentage {
        match value.unpack() {
            stylo::UnpackedLengthPercentage::Length(px) => {
                LengthPercentage::length(taffy::in_64ths(px.px()))
            }
            stylo::UnpackedLengthPercentage::Percentage(fraction) => {
                LengthPercentage::percent(fraction.0)
            }
            stylo::UnpackedLengthPercentage::Calc(_) => LengthPercentage::calc(self.insert(value)),
        }
    }

    fn fallback(&mut self, value: &stylo::Size) -> LengthPercentageAuto {
        let length = length_of_size(value);
        length.map_or(LengthPercentageAuto::AUTO, |value| {
            self.length(&value).into()
        })
    }

    fn max(&mut self, value: &stylo::MaxSize) -> LengthPercentageAuto {
        let length = length_of_max(value);
        length.map_or(LengthPercentageAuto::AUTO, |value| {
            self.length(&value).into()
        })
    }

    fn dimension(&mut self, value: &stylo::Size) -> Dimension {
        match value {
            stylo::Size::LengthPercentage(value) => self.length(&value.0).into(),
            stylo::Size::Auto => Dimension::AUTO,
            stylo::Size::MinContent => Dimension::min_content(),
            stylo::Size::MaxContent => Dimension::max_content(),
            stylo::Size::FitContent => Dimension::fit_content(),
            stylo::Size::FitContentFunction(limit) => match limit.0.unpack() {
                stylo::UnpackedLengthPercentage::Length(px) => Dimension::fit_content_px(px.px()),
                stylo::UnpackedLengthPercentage::Percentage(fraction) => {
                    Dimension::fit_content_percent(fraction.0)
                }
                stylo::UnpackedLengthPercentage::Calc(_) => {
                    Dimension::fit_content_calc(self.insert(&limit.0))
                }
            },
            stylo::Size::Stretch | stylo::Size::WebkitFillAvailable => Dimension::stretch(),
            stylo::Size::AnchorSizeFunction(_) | stylo::Size::AnchorContainingCalcFunction(_) => {
                let length = length_of_size(value);
                length.map_or(Dimension::AUTO, |value| self.length(&value).into())
            }
        }
    }

    fn margin(&mut self, value: &stylo::MarginVal) -> LengthPercentageAuto {
        if matches!(value, stylo::MarginVal::Auto) {
            return LengthPercentageAuto::AUTO;
        }
        let length = length_of_margin(value);
        length.map_or(LengthPercentageAuto::ZERO, |value| {
            self.length(&value).into()
        })
    }

    fn inset(&mut self, value: &stylo::InsetVal) -> LengthPercentageAuto {
        let length = length_of_inset(value);
        length.map_or(LengthPercentageAuto::AUTO, |value| {
            self.length(&value).into()
        })
    }

    fn gap(&mut self, value: &stylo::Gap) -> LengthPercentage {
        match value {
            stylo::Gap::LengthPercentage(value) => self.length(&value.0),
            stylo::Gap::Normal => LengthPercentage::ZERO,
        }
    }

    fn tracks(
        &mut self,
        value: &stylo::GridTemplateComponent,
    ) -> Vec<taffy::GridTemplateComponent<Atom>> {
        let stylo::GenericGridTemplateComponent::TrackList(list) = value else {
            return Vec::new();
        };
        list.values
            .iter()
            .map(|track| match track {
                stylo::TrackListValue::TrackSize(size) => {
                    taffy::GridTemplateComponent::Single(self.track(size))
                }
                stylo::TrackListValue::TrackRepeat(repeat) => {
                    taffy::GridTemplateComponent::Repeat(taffy::GridTemplateRepetition {
                        count: track_repeat(repeat.count),
                        tracks: repeat
                            .track_sizes
                            .iter()
                            .map(|size| self.track(size))
                            .collect(),
                        line_names: repeat
                            .line_names
                            .iter()
                            .map(|names| names.iter().map(|name| name.0.clone()).collect())
                            .collect(),
                    })
                }
            })
            .collect()
    }

    fn track(
        &mut self,
        value: &stylo::TrackSize<stylo::LengthPercentage>,
    ) -> taffy::TrackSizingFunction {
        use stylo::{TrackBreadth as B, TrackSize as S};
        use taffy::{MaxTrackSizingFunction as Max, MinTrackSizingFunction as Min};
        let (min, max) = match value {
            S::Breadth(breadth) => (breadth, breadth),
            S::Minmax(min, max) => (min, max),
            S::FitContent(B::Breadth(length)) => {
                return taffy::MinMax {
                    min: Min::AUTO,
                    max: Max::fit_content(self.length(length)),
                };
            }
            S::FitContent(_) => (&B::Auto, &B::Auto),
        };
        let min = match min {
            B::Breadth(length) => self.length(length).into(),
            B::MinContent => Min::MIN_CONTENT,
            B::MaxContent => Min::MAX_CONTENT,
            B::Auto | B::Flex(_) => Min::AUTO,
        };
        let max = match max {
            B::Breadth(length) => self.length(length).into(),
            B::MinContent => Max::MIN_CONTENT,
            B::MaxContent => Max::MAX_CONTENT,
            B::Auto => Max::AUTO,
            B::Flex(fraction) => Max::from_fr(fraction.0),
        };
        taffy::MinMax { min, max }
    }

    fn subgrid(
        &mut self,
        pos: &style::properties::style_structs::Position,
        display: stylo::Display,
        css: &stylo::ComputedValues,
    ) -> Option<Box<taffy::SubgridTemplate<Atom>>> {
        let columns = subgrid_line_names(&pos.grid_template_columns);
        let rows = subgrid_line_names(&pos.grid_template_rows);
        if columns.is_none() && rows.is_none() {
            return None;
        }
        Some(Box::new(taffy::SubgridTemplate {
            columns,
            rows,
            normal_gap: taffy::Size {
                width: matches!(pos.column_gap, stylo::Gap::Normal),
                height: matches!(pos.row_gap, stylo::Gap::Normal),
            },
            is_independent: !is_subgrid(css, display),
        }))
    }

    pub(crate) fn style(&mut self, css: &stylo::ComputedValues) -> taffy::Style<Atom> {
        let display = *css.get_display();
        let pos = css.get_position();
        let padding = css.get_padding();
        let margin = css.get_margin();
        let border = css.get_border();
        let position_value = position(css.get_box().position);
        let direction_value = *css.get_direction();
        let rtl = direction_value == stylo::Direction::Rtl;
        let display_value = match display.inside() {
            stylo::DisplayInside::Flex | stylo::DisplayInside::WebkitBox => taffy::Display::Flex,
            stylo::DisplayInside::Grid | stylo::DisplayInside::Table => taffy::Display::Grid,
            stylo::DisplayInside::FlowRoot => taffy::Display::FlowRoot,
            _ if display.outside() == stylo::DisplayOutside::TableCaption => {
                taffy::Display::FlowRoot
            }
            stylo::DisplayInside::None => taffy::Display::None,
            // As in Chromium, a size container has a formatting context of its own.
            _ if is_size_container(css) => taffy::Display::FlowRoot,
            _ => taffy::Display::Block,
        };
        let legacy_box = display.inside() == stylo::DisplayInside::WebkitBox;
        let flex_direction = match css.get_box()._webkit_box_orient {
            _ if !legacy_box => flex_direction(pos.flex_direction),
            stylo::BoxOrient::Horizontal => taffy::FlexDirection::Row,
            stylo::BoxOrient::Vertical => taffy::FlexDirection::Column,
        };
        let border_size = |width: &stylo::BorderSideWidth, edge: stylo::BorderStyle| {
            LengthPercentage::length(if edge.none_or_hidden() {
                0.0
            } else {
                width.0.to_f32_px()
            })
        };
        let line_names = |component: &stylo::GridTemplateComponent| match component {
            stylo::GenericGridTemplateComponent::TrackList(list) => list
                .line_names
                .iter()
                .map(|names| names.iter().map(|name| name.0.clone()).collect())
                .collect(),
            _ => Vec::new(),
        };
        let areas = match &pos.grid_template_areas {
            stylo::GridTemplateAreas::None => None,
            stylo::GridTemplateAreas::Areas(areas) => Some(taffy::GridTemplateAreas {
                areas: areas.0.areas.iter().map(grid_template_area).collect(),
                row_count: saturating_u16(areas.0.strings.len() as i32),
                column_count: saturating_u16(areas.0.width as i32),
            }),
        };

        taffy::Style {
            display: display_value,
            position: position_value,
            float: float(css.get_box().float, rtl),
            clear: clear(css.get_box().clear, rtl),
            direction: direction(direction_value),
            box_sizing: box_sizing(*css.get_box_sizing()),
            contain: contain(*css.get_contain(), display),
            item_is_table: display.inside() == stylo::DisplayInside::Table,
            overflow: taffy::Point {
                x: overflow(*css.get_overflow_x()),
                y: overflow(*css.get_overflow_y()),
            },
            size: taffy::Size {
                width: self.dimension(&pos.width),
                height: self.dimension(&pos.height),
            },
            min_size: taffy::Size {
                width: self.fallback(&pos.min_width),
                height: self.fallback(&pos.min_height),
            },
            max_size: taffy::Size {
                width: self.max(&pos.max_width),
                height: self.max(&pos.max_height),
            },
            aspect_ratio: aspect_ratio(pos.aspect_ratio),
            inset: taffy::Rect {
                left: self.inset(&pos.left),
                right: self.inset(&pos.right),
                top: self.inset(&pos.top),
                bottom: self.inset(&pos.bottom),
            },
            margin: taffy::Rect {
                left: self.margin(&margin.margin_left),
                right: self.margin(&margin.margin_right),
                top: self.margin(&margin.margin_top),
                bottom: self.margin(&margin.margin_bottom),
            },
            padding: taffy::Rect {
                left: self.length(&padding.padding_left.0),
                right: self.length(&padding.padding_right.0),
                top: self.length(&padding.padding_top.0),
                bottom: self.length(&padding.padding_bottom.0),
            },
            border: taffy::Rect {
                left: border_size(&border.border_left_width, border.border_left_style),
                right: border_size(&border.border_right_width, border.border_right_style),
                top: border_size(&border.border_top_width, border.border_top_style),
                bottom: border_size(&border.border_bottom_width, border.border_bottom_style),
            },
            gap: taffy::Size {
                width: self.gap(&pos.column_gap),
                height: self.gap(&pos.row_gap),
            },
            align_content: content_alignment(pos.align_content, display),
            justify_content: justify_content(
                pos.justify_content,
                pos.flex_direction,
                direction_value,
                display,
            ),
            align_items: default_item_alignment(pos.align_items.0, false),
            align_self: item_alignment(pos.align_self.0, false),
            justify_items: default_item_alignment((pos.justify_items.computed.0).0, rtl),
            justify_self: item_alignment(pos.justify_self.0, rtl),
            text_align: text_align(*css.get_text_align()),
            flex_direction,
            flex_wrap: if legacy_box {
                taffy::FlexWrap::NoWrap
            } else {
                flex_wrap(pos.flex_wrap)
            },
            flex_grow: pos.flex_grow.0,
            flex_shrink: pos.flex_shrink.0,
            flex_basis: match &pos.flex_basis {
                stylo::FlexBasis::Content => Dimension::max_content(),
                stylo::FlexBasis::Size(size) => self.dimension(size),
            },
            grid_auto_flow: grid_auto_flow(pos.grid_auto_flow),
            grid_template_rows: self.tracks(&pos.grid_template_rows),
            grid_template_columns: self.tracks(&pos.grid_template_columns),
            grid_template_row_names: line_names(&pos.grid_template_rows),
            grid_template_column_names: line_names(&pos.grid_template_columns),
            grid_template_areas: areas,
            subgrid: self.subgrid(pos, display, css),
            grid_auto_rows: pos
                .grid_auto_rows
                .0
                .iter()
                .map(|size| self.track(size))
                .collect(),
            grid_auto_columns: pos
                .grid_auto_columns
                .0
                .iter()
                .map(|size| self.track(size))
                .collect(),
            grid_row: taffy::Line {
                start: grid_line(&pos.grid_row_start),
                end: grid_line(&pos.grid_row_end),
            },
            grid_column: taffy::Line {
                start: grid_line(&pos.grid_column_start),
                end: grid_line(&pos.grid_column_end),
            },
            ..Default::default()
        }
    }
}
