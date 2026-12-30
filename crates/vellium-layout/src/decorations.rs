// SPDX-License-Identifier: MIT

use parley::layout::GlyphRun;
use style::{
    computed_value_flags::ComputedValueFlags,
    properties::ComputedValues,
    values::{
        computed::{TextDecorationLine, TextDecorationSkipInk, TextDecorationStyle},
        generics::text::GenericTextDecorationLength,
        specified::box_::{DisplayInside, DisplayOutside},
    },
};
use vellium_mirror::Document;
use vellium_text::TextBrush;
use vellium_types::{
    NodeId,
    fragment::{DecorationKind, DecorationSpan, DecorationStyle, PaintColor},
};

use crate::paint;

/// The lines on a run of text. `underline_shift` gives how far the underline
/// of an ancestor is from where the text puts it. `ink` gives the parts of a
/// band that the glyphs cover.
pub(crate) fn spans(
    document: &Document,
    first_ancestor: Option<NodeId>,
    css: &ComputedValues,
    run: &GlyphRun<'_, TextBrush>,
    (x, baseline): ([f32; 2], f32),
    underline_shift: impl Fn(NodeId) -> f32,
    ink: impl Fn([f32; 2]) -> Vec<[f32; 2]>,
) -> Box<[DecorationSpan]> {
    if x[0] >= x[1]
        || !css
            .flags
            .contains(ComputedValueFlags::HAS_TEXT_DECORATION_LINES)
    {
        return Box::default();
    }
    let mut result = Vec::new();
    append(&mut result, css, run, x, baseline, 0.0);
    if propagates_into(css) {
        let mut parent = first_ancestor;
        while let Some(node) = parent {
            let Some(css) = document.computed_style(node) else {
                break;
            };
            if !css
                .flags
                .contains(ComputedValueFlags::HAS_TEXT_DECORATION_LINES)
            {
                break;
            }
            append(&mut result, &css, run, x, baseline, underline_shift(node));
            if !propagates_into(&css) {
                break;
            }
            parent = document.flat_parent(node);
        }
    }
    if css.get_inherited_text().text_decoration_skip_ink != TextDecorationSkipInk::None {
        for span in &mut result {
            if span.kind != DecorationKind::LineThrough {
                span.gaps = gaps(ink(span.band()), span.x, span.thickness.min(13.0));
            }
        }
    }
    result.into_boxed_slice()
}

/// The breaks in a line for the ink that crosses it, with some room on both
/// sides.
fn gaps(mut ink: Vec<[f32; 2]>, x: [f32; 2], room: f32) -> Box<[[f32; 2]]> {
    ink.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut gaps: Vec<[f32; 2]> = Vec::new();
    for [start, end] in ink {
        let [start, end] = [(start - room).max(x[0]), (end + room).min(x[1])];
        match gaps.last_mut() {
            Some(last) if start <= last[1] => last[1] = last[1].max(end),
            _ if start < end => gaps.push([start, end]),
            _ => {}
        }
    }
    gaps.into_boxed_slice()
}

// An ancestor's line decorations follow in-flow text through nested inline and block boxes.
fn propagates_into(css: &ComputedValues) -> bool {
    let display = css.get_display();
    !css.get_box().position.is_absolutely_positioned()
        && !css.get_float().is_floating()
        && (display.outside() != DisplayOutside::Inline
            || matches!(
                display.inside(),
                DisplayInside::Flow | DisplayInside::Contents
            ))
}

pub(crate) fn style(css: &ComputedValues) -> Option<DecorationStyle> {
    Some(match css.get_text_decoration_style() {
        TextDecorationStyle::Solid => DecorationStyle::Solid,
        TextDecorationStyle::Double => DecorationStyle::Double,
        TextDecorationStyle::Dotted => DecorationStyle::Dotted,
        TextDecorationStyle::Dashed => DecorationStyle::Dashed,
        TextDecorationStyle::Wavy => DecorationStyle::Wavy,
        TextDecorationStyle::None => return None,
    })
}

pub(crate) fn color(css: &ComputedValues) -> PaintColor {
    let color = css.get_text_decoration_color();
    if color.is_currentcolor() {
        // Chromium takes that of the stroke of the text, or else of its fill.
        paint::line_color(css)
    } else {
        paint::color(&color.resolve_to_absolute(css.get_color()))
    }
}

/// The thickness of a line, where `from-font` takes the font's own if it is known.
pub(crate) fn thickness(css: &ComputedValues, font: Option<f32>) -> f32 {
    let size = css.get_font().font_size.used_size.0;
    match css.get_text_decoration_thickness() {
        GenericTextDecorationLength::LengthPercentage(value) => value.resolve(size).px().max(0.0),
        GenericTextDecorationLength::FromFont if font.is_some() => font.unwrap_or(1.0).max(1.0),
        GenericTextDecorationLength::Auto | GenericTextDecorationLength::FromFont => {
            (size.px() / 10.0).max(1.0)
        }
    }
}

/// How far an underline is below the baseline, as Chromium places it.
pub(crate) fn underline_offset(css: &ComputedValues, thickness: f32) -> f32 {
    let size = css.get_font().font_size.used_size.0;
    css.get_text_underline_offset().non_auto().map_or_else(
        || (thickness / 2.0).ceil().max(1.0),
        |offset| offset.resolve(size).px(),
    )
}

fn append(
    result: &mut Vec<DecorationSpan>,
    css: &ComputedValues,
    glyphs: &GlyphRun<'_, TextBrush>,
    x: [f32; 2],
    baseline: f32,
    underline_shift: f32,
) {
    let lines = *css.get_text_decoration_line();
    if !lines.intersects(
        TextDecorationLine::UNDERLINE
            | TextDecorationLine::OVERLINE
            | TextDecorationLine::LINE_THROUGH,
    ) || css.get_display().inside() == DisplayInside::Contents
    {
        return;
    }
    let Some(style) = style(css) else {
        return;
    };
    let color = color(css);
    let font_size = css.get_font().font_size.used_size.0;
    let run = glyphs.run();
    let metrics = run.font_metrics();
    let scale = font_size.px() / run.font_size().max(f32::MIN_POSITIVE);
    let underline = thickness(css, Some(metrics.underline_size * scale));
    let through = thickness(css, Some(metrics.strikethrough_size * scale));
    let span = glyphs.span_metrics();
    let ascent = span.ascent * font_size.px() / span.font_size.max(f32::MIN_POSITIVE);
    for (flag, kind, offset, font_thickness) in [
        (
            TextDecorationLine::UNDERLINE,
            DecorationKind::Underline,
            underline_offset(css, underline) + underline_shift,
            metrics.underline_size,
        ),
        (
            TextDecorationLine::OVERLINE,
            DecorationKind::Overline,
            -ascent - underline.floor().max(1.0),
            metrics.underline_size,
        ),
        (
            TextDecorationLine::LINE_THROUGH,
            DecorationKind::LineThrough,
            (0.5 - ascent / 3.0 - through / 2.0).floor(),
            metrics.strikethrough_size,
        ),
    ] {
        if lines.contains(flag) {
            let thickness = thickness(css, Some(font_thickness * scale));
            if thickness > 0.0 {
                result.push(DecorationSpan {
                    x,
                    y: baseline + offset,
                    thickness,
                    style,
                    color,
                    kind,
                    gaps: Box::default(),
                });
            }
        }
    }
}
