// SPDX-License-Identifier: MIT
//! Canvas glyph runs: their pixel bounds and their Vello drawing.

use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::NormalizedCoord,
    outline::{DrawSettings, OutlinePen},
    prelude::Size,
};
use vello::{
    Glyph, Scene,
    kurbo::{Affine, BezPath, Rect, Stroke},
    peniko::{Brush, Fill},
};

use crate::{Font, within};

/// Hinting can move an outline past its unhinted bounds.
const HINTING_MARGIN: f64 = 3.0;

/// The largest size of a font, in pixels, that Vello draws glyphs at. The
/// parts that show of larger ones are cut out here.
const LARGE: f64 = 4096.0;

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
    seen: Rect,
) {
    let [a, b, c, d, ..] = matrix.as_coeffs();
    let scale = a.hypot(b).max(c.hypot(d));
    for (font, glyphs) in runs {
        if f64::from(font.size) * scale > LARGE {
            draw_large(scene, font, glyphs, matrix, outline, (brush, alpha), seen);
            continue;
        }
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

fn draw_large(
    scene: &mut Scene,
    font: &Font,
    glyphs: &[Glyph],
    matrix: Affine,
    stroke: Option<&Stroke>,
    (brush, alpha): (&Brush, f32),
    seen: Rect,
) {
    let Ok(face) = FontRef::from_index(font.data.data.data(), font.data.index) else {
        return;
    };
    let coords = font.coords.iter().copied();
    let coords: Vec<_> = coords.map(NormalizedCoord::from_bits).collect();
    let outlines = face.outline_glyphs();
    let brush = brush.clone().multiply_alpha(alpha);
    for glyph in glyphs {
        let mut pen = Pen::default();
        let settings = DrawSettings::unhinted(Size::new(font.size), coords.as_slice());
        let drawn = (outlines.get(GlyphId::new(glyph.id)))
            .is_some_and(|outline| outline.draw(settings, &mut pen).is_ok());
        if !drawn {
            continue;
        }
        let place = Affine::translate((f64::from(glyph.x), f64::from(glyph.y)));
        let glyph = matrix * place;
        // The brush stays where the text is.
        let turn = Some(place.inverse());
        match (within(&pen.0, stroke, glyph, seen), stroke) {
            (Some(path), _) => {
                scene.fill(Fill::NonZero, Affine::IDENTITY, &brush, Some(matrix), &path);
            }
            (None, None) => scene.fill(Fill::NonZero, glyph, &brush, turn, &pen.0),
            (None, Some(stroke)) => scene.stroke(stroke, glyph, &brush, turn, &pen.0),
        }
    }
}

/// The outline of a glyph, with its y axis down.
#[derive(Default)]
struct Pen(BezPath);

fn down(x: f32, y: f32) -> (f64, f64) {
    (f64::from(x), -f64::from(y))
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(down(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(down(x, y));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to(down(cx, cy), down(x, y));
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.curve_to(down(ax, ay), down(bx, by), down(x, y));
    }

    fn close(&mut self) {
        self.0.close_path();
    }
}
