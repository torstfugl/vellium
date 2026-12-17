// SPDX-License-Identifier: MIT
//! Canvas glyph runs: their pixel bounds and their Vello drawing.

use skrifa::{FontRef, GlyphId, MetadataProvider, instance::NormalizedCoord, prelude::Size};
use vello::{
    Glyph, Scene,
    kurbo::{Affine, Rect, Stroke},
    peniko::{Brush, Fill},
};

use crate::Font;

/// Hinting can move an outline past its unhinted bounds.
const HINTING_MARGIN: f64 = 3.0;

/// Whole bitmap pixels that the glyphs can touch, within `canvas`. `None` means
/// that nothing shows.
pub(crate) fn bounds(
    runs: &[(Font, Vec<Glyph>)],
    matrix: Affine,
    outline: Option<&Stroke>,
    canvas: Rect,
) -> Option<Rect> {
    let spread = outline.map_or(0.0, |outline| {
        outline.width / 2.0 * outline.miter_limit.max(std::f64::consts::SQRT_2)
    });
    let mut area: Option<Rect> = None;
    for (font, glyphs) in runs {
        let Ok(face) = FontRef::from_index(font.data.data.data(), font.data.index) else {
            return Some(canvas);
        };
        let coords: Vec<_> = font
            .coords
            .iter()
            .map(|&coord| NormalizedCoord::from_bits(coord))
            .collect();
        let metrics = face.glyph_metrics(Size::new(font.size), coords.as_slice());
        for glyph in glyphs {
            let Some(ink) = metrics.bounds(GlyphId::new(glyph.id)) else {
                return Some(canvas);
            };
            if ink.x_min >= ink.x_max && ink.y_min >= ink.y_max {
                continue;
            }
            let ink = Rect::new(
                f64::from(glyph.x + ink.x_min),
                f64::from(glyph.y - ink.y_max),
                f64::from(glyph.x + ink.x_max),
                f64::from(glyph.y - ink.y_min),
            );
            let ink = matrix.transform_rect_bbox(ink.inflate(spread, spread));
            area = Some(area.map_or(ink, |area| area.union(ink)));
        }
    }
    let area = area?
        .inflate(HINTING_MARGIN, HINTING_MARGIN)
        .expand()
        .intersect(canvas);
    (!area.is_zero_area()).then_some(area)
}

pub(crate) fn draw(
    scene: &mut Scene,
    runs: &[(Font, Vec<Glyph>)],
    matrix: Affine,
    outline: Option<&Stroke>,
    brush: &Brush,
    alpha: f32,
) {
    for (font, glyphs) in runs {
        let builder = scene
            .draw_glyphs(&font.data)
            .font_size(font.size)
            .transform(matrix)
            .normalized_coords(&font.coords)
            .hint(true)
            .brush(brush)
            .brush_alpha(alpha);
        match outline {
            Some(outline) => builder.draw(outline, glyphs.iter().copied()),
            None => builder.draw(Fill::NonZero, glyphs.iter().copied()),
        }
    }
}
