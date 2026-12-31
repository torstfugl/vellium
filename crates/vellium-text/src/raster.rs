// SPDX-License-Identifier: MIT

use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    zeno::{Format, Transform, Vector},
};
use vellium_types::render::{Bitmap, BitmapFormat, GlyphKey, ResourceUpdate};

use crate::{FontInstance, Synthesis, outline::GrayOutlines};

/// The largest font size, in device pixels, that glyphs have bitmaps for. The
/// outlines of larger ones are filled, which takes memory only for what shows.
/// Up to about this size the bitmaps of a long text take less than what draws
/// the outlines, and are faster.
pub const MAX_BITMAP_SIZE: f32 = 1024.0;

/// The scale of the bitmap for a glyph at `scale`, in the units of
/// [`GlyphKey::scale`]. Color glyphs have no outlines to fill, so the bitmap of
/// a large one is enlarged.
fn bitmap_scale(size: f32, scale: u32) -> u32 {
    let most = MAX_BITMAP_SIZE / size * 1024.0;
    if scale as f32 <= most {
        scale
    } else {
        (most as u32).max(1)
    }
}

#[derive(Default)]
pub struct GlyphRasterizer {
    context: ScaleContext,
    outlines: GrayOutlines,
}

impl std::fmt::Debug for GlyphRasterizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlyphRasterizer").finish_non_exhaustive()
    }
}

impl GlyphRasterizer {
    pub fn rasterize(&mut self, key: GlyphKey, instance: &FontInstance) -> ResourceUpdate {
        let full = key;
        let key = GlyphKey {
            scale: bitmap_scale(instance.size, key.scale),
            ..key
        };
        let enlarged = full.scale as f32 / key.scale as f32;
        let image = u16::try_from(key.glyph_id)
            .ok()
            .and_then(|glyph| {
                let font =
                    FontRef::from_index(instance.font.data.as_ref(), instance.font.index as usize)?;
                let size = instance.size * key.raster_scale();
                let mut scaler = self
                    .context
                    .builder(font)
                    .size(size)
                    .hint(true)
                    .normalized_coords(instance.coords.iter().copied())
                    .build();
                // Swash's outline y axis points up. The device y axis points down.
                let offset = Vector::new(
                    f32::from(key.phase[0]) * 0.25 / enlarged,
                    f32::from(key.phase[1]) * -0.25 / enlarged,
                );
                Render::new(&[
                    Source::ColorOutline(0),
                    Source::ColorBitmap(StrikeWith::BestFit),
                ])
                .offset(offset)
                .render(&mut scaler, glyph)
                .or_else(|| self.outlines.render(key, instance, offset))
                .or_else(|| {
                    // Swash emboldens as FreeType does, growing the outline
                    // up and to the right by twice the strength; shift it
                    // back to grow it evenly, as Skia's fake bold does. It
                    // slants after emboldening, a little unlike Chromium.
                    let synthesis = instance.synthesis;
                    let half = if synthesis.bold {
                        crate::outline::fake_bold_width(instance.size) * key.raster_scale() / 2.0
                    } else {
                        0.0
                    };
                    let skew = if synthesis.italic {
                        crate::outline::FAKE_ITALIC_SKEW
                    } else {
                        0.0
                    };
                    Render::new(&[Source::Outline, Source::Bitmap(StrikeWith::BestFit)])
                        .format(Format::Alpha)
                        .embolden(half)
                        .transform((synthesis != Synthesis::default()).then(|| {
                            Transform::new(1.0, 0.0, skew, 1.0, -half - skew * half, -half)
                        }))
                        .offset(offset)
                        .render(&mut scaler, glyph)
                })
            })
            .unwrap_or_default();
        let placement = image.placement;
        let (format, channels, mut data) = match image.content {
            Content::Color => (BitmapFormat::Rgba8SrgbPremultiplied, 4, image.data),
            Content::Mask => (BitmapFormat::R8Coverage, 1, image.data),
            Content::SubpixelMask => (
                BitmapFormat::R8Coverage,
                1,
                image
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| pixel[3])
                    .collect(),
            ),
        };
        // Color bitmaps can have RGB in transparent pixels. Normalize their RGBA
        // to the premultiplied representation expected by the resource stream.
        if matches!(image.source, Source::ColorBitmap(_)) {
            vellium_assets::premultiply_rgba(&mut data);
        }
        ResourceUpdate::PutGlyph {
            key: full,
            bitmap: Bitmap {
                size: [placement.width, placement.height],
                stride: placement.width * channels,
                format,
                pixels: data.into(),
            },
            bearing: [placement.left, placement.top],
            enlarged,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use parley::{FontData, fontique::Blob};
    use vellium_types::render::FontInstanceId;

    use super::*;

    #[test]
    fn a_bitmap_stays_within_the_largest_size() {
        let bytes = include_bytes!(
            "../../../tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.ttf"
        );
        let mut raster = GlyphRasterizer::default();
        let mut draw = |size: f32, scale: u32| {
            let font = FontData {
                data: Blob::new(Arc::new(bytes.as_slice())),
                index: 0,
            };
            let instance = FontInstance {
                font,
                size,
                coords: Vec::new(),
                synthesis: Synthesis::default(),
            };
            let key = GlyphKey {
                font: FontInstanceId(1),
                glyph_id: 36,
                phase: [2, 0],
                scale,
            };
            let ResourceUpdate::PutGlyph {
                key: own,
                bitmap,
                enlarged,
                ..
            } = raster.rasterize(key, &instance)
            else {
                unreachable!()
            };
            assert_eq!(own, key);
            (bitmap.size.map(|side| side as f32), enlarged)
        };
        for (size, scale) in [(16.0, 1024), (1024.0, 1024), (512.0, 2048)] {
            assert_eq!(draw(size, scale).1, 1.0);
        }
        let (whole, _) = draw(1024.0, 1024);
        for (size, scale) in [(1100.0, 1024), (10_000.0, 1024), (10_000.0, 8192)] {
            let (part, enlarged) = draw(size, scale);
            let by = size * scale as f32 / 1024.0 / 1024.0;
            for axis in 0..2 {
                assert!(part[axis] <= whole[axis] + 1.0);
                let off = part[axis] * enlarged / (whole[axis] * by) - 1.0;
                assert!(off.abs() < 0.02, "{size} {scale}: {off}");
            }
        }
    }
}
