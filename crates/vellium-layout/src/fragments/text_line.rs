// SPDX-License-Identifier: MIT
//! A line that highlights and IME composition draw at text already laid out.

use style::{properties::ComputedValues, values::computed::TextDecorationLine};
use vellium_types::fragment::{
    DecorationKind, DecorationSpan, DecorationStyle, Fragment, FragmentContent, PaintColor,
};

use crate::{decorations, paint};

/// The decoration a highlight adds, with `y` from the baseline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Line {
    pub kind: DecorationKind,
    pub style: DecorationStyle,
    pub color: PaintColor,
    pub thickness: f32,
    pub y: f32,
}

impl Line {
    pub(super) fn of(css: &ComputedValues) -> Option<Self> {
        let lines = *css.get_text_decoration_line();
        let kind = if lines.contains(TextDecorationLine::UNDERLINE) {
            DecorationKind::Underline
        } else if lines.contains(TextDecorationLine::LINE_THROUGH) {
            DecorationKind::LineThrough
        } else {
            return None;
        };
        let size = css.get_font().font_size.used_size.0;
        // The font's own metrics belong to shaping. These are the usual
        // positions for a Latin font.
        let y = match kind {
            DecorationKind::Underline => css
                .get_text_underline_offset()
                .non_auto()
                .map_or((size.px() * 0.1).max(1.0), |offset| {
                    offset.resolve(size).px()
                }),
            _ => size.px() * -0.3,
        };
        Some(Self {
            kind,
            style: decorations::style(css)?,
            color: paint::color(
                &css.get_text_decoration_color()
                    .resolve_to_absolute(css.get_color()),
            ),
            thickness: decorations::thickness(css, None),
            y,
        })
    }

    /// Adds the line between two positions of a text fragment.
    pub(super) fn draw(self, fragment: &mut Fragment, x: [f32; 2]) {
        let FragmentContent::Text(runs) = &mut fragment.content else {
            return;
        };
        let Some(run) = runs.first_mut().filter(|_| x[0] < x[1]) else {
            return;
        };
        let mut spans = std::mem::take(&mut run.decoration_spans).into_vec();
        spans.push(DecorationSpan {
            x,
            y: run.baseline + self.y,
            thickness: self.thickness,
            style: self.style,
            color: self.color,
            kind: self.kind,
        });
        run.decoration_spans = spans.into_boxed_slice();
    }
}
