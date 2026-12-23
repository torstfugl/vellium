// SPDX-License-Identifier: MIT

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use rayon::prelude::*;
use vellium_assets::{ImageCatalog, Resources};
use vellium_text::{FontInstance, Fonts, GlyphRasterizer};
use vellium_types::{
    NodeId, Point,
    engine::EngineError,
    fragment::{BackgroundImage, Fragment, FragmentContent},
    render::{
        Bitmap, BitmapFormat, FontInstanceId, GlyphKey, ImageKey, ResourceKey, ResourceSender,
        ResourceUpdate,
    },
};

use crate::LayoutEngine;

/// The most bytes of glyph bitmaps to hold for text that a transform scales.
pub(crate) const SCALED_GLYPH_BYTES: u64 = 32 * 1024 * 1024;

/// The bitmap of each glyph of a fragment, whose space starts at `origin`,
/// with the font size it is made at in device pixels.
fn glyphs<'a>(
    fragment: &'a Fragment,
    origin: Point,
    fonts: &'a Fonts,
    dpr: f64,
) -> impl Iterator<Item = (GlyphKey, Option<&'a FontInstance>)> {
    let runs = match &fragment.content {
        FragmentContent::Text(runs) => &runs[..],
        _ => &[],
    };
    runs.iter().flat_map(move |run| {
        let font = fonts.instance(run.font);
        let dpr = dpr * f64::from(run.scale);
        run.glyphs.iter().map(move |glyph| {
            let position = GlyphKey::snap(origin.offset(glyph.position), dpr);
            let key = GlyphKey::for_position(run.font, glyph.glyph_id, position, dpr);
            (key, font)
        })
    })
}

pub(crate) struct Uploads {
    sender: ResourceSender,
    /// The bytes of the glyphs sent for scaled text.
    scaled: HashMap<GlyphKey, u64>,
    scaled_bytes: u64,
    sent: HashSet<ResourceKey>,
    sent_fonts: HashSet<FontInstanceId>,
    font_bytes: HashMap<u64, Arc<[u8]>>,
}

impl Uploads {
    pub fn new(sender: ResourceSender) -> Self {
        Self {
            sender,
            scaled: HashMap::new(),
            scaled_bytes: 0,
            sent: HashSet::new(),
            sent_fonts: HashSet::new(),
            font_bytes: HashMap::new(),
        }
    }

    pub fn document(&self) -> vellium_types::DocumentId {
        self.sender.document()
    }

    pub fn send(&self, update: ResourceUpdate) -> Result<(), EngineError> {
        self.sender
            .send(update)
            .map(|_| ())
            .map_err(|error| EngineError::Resource(error.to_string()))
    }

    pub fn resize_canvas(&mut self, id: NodeId, size: [u32; 2]) -> Result<(), EngineError> {
        self.send(ResourceUpdate::ResizeCanvas { id, size })?;
        // Resize creates a GPU canvas version, even for a zero-sized bitmap.
        self.sent.insert(ResourceKey::Canvas(id));
        Ok(())
    }

    pub fn release_canvas(&mut self, id: NodeId) -> Result<(), EngineError> {
        let key = ResourceKey::Canvas(id);
        if self.sent.contains(&key) {
            self.send(ResourceUpdate::Free { key })?;
            self.sent.remove(&key);
        }
        Ok(())
    }

    pub fn canvas_fonts(
        &mut self,
        fonts: &Fonts,
        used: Vec<FontInstanceId>,
    ) -> Result<(), EngineError> {
        for id in used {
            if self.sent_fonts.contains(&id) {
                continue;
            }
            let font = fonts
                .instance(id)
                .ok_or_else(|| EngineError::Resource(format!("missing canvas font {}", id.0)))?;
            let data = &font.font.data;
            let bytes = self
                .font_bytes
                .entry(data.id())
                .or_insert_with(|| Arc::from(data.as_ref()))
                .clone();
            self.send(ResourceUpdate::PutFont {
                id,
                bytes,
                index: font.font.index,
                size_bits: font.size.to_bits(),
                coords: font.coords.as_slice().into(),
            })?;
            self.sent_fonts.insert(id);
        }
        Ok(())
    }

    pub fn canvas_images(
        &mut self,
        catalog: &mut ImageCatalog,
        used: Vec<ImageKey>,
    ) -> Result<(), EngineError> {
        for key in used {
            if self.sent.contains(&ResourceKey::Image(key)) {
                continue;
            }
            let bitmap = catalog.bitmap(key).cloned().ok_or_else(|| {
                EngineError::Resource(format!("missing decoded canvas image {}", key.0))
            })?;
            self.send_image(catalog, key, bitmap)?;
        }
        Ok(())
    }

    fn send_image(
        &mut self,
        catalog: &mut ImageCatalog,
        key: ImageKey,
        bitmap: Bitmap,
    ) -> Result<(), EngineError> {
        self.send(ResourceUpdate::PutImage { key, bitmap })?;
        self.sent.insert(ResourceKey::Image(key));
        catalog.did_upload(key);
        Ok(())
    }

    /// About how many bytes the bitmaps of scaled text take, counted once
    /// each, with those not made yet at half the square of their font size.
    fn scaled_glyphs<'a>(
        &self,
        texts: impl Iterator<Item = (&'a Fragment, Point)>,
        fonts: &'a Fonts,
        dpr: f64,
    ) -> HashMap<GlyphKey, u64> {
        let unscaled = GlyphKey::units(dpr);
        texts
            .flat_map(|(fragment, origin)| glyphs(fragment, origin, fonts, dpr))
            .filter(|(key, _)| key.scale != unscaled)
            .map(|(key, font)| {
                let bytes = self.scaled.get(&key).copied().unwrap_or_else(|| {
                    let size = font.map_or(0.0, |font| font.size * key.raster_scale());
                    (size * size / 2.0) as u64
                });
                (key, bytes)
            })
            .collect()
    }

    /// Whether the bitmaps of these texts would take more than scaled text may.
    pub fn exceeds<'a>(
        &self,
        texts: impl Iterator<Item = (&'a Fragment, Point)>,
        fonts: &'a Fonts,
        dpr: f64,
    ) -> bool {
        let new: u64 = self
            .scaled_glyphs(texts, fonts, dpr)
            .iter()
            .filter(|(key, _)| !self.scaled.contains_key(key))
            .map(|(_, bytes)| bytes)
            .sum();
        new > 0 && self.scaled_bytes + new > SCALED_GLYPH_BYTES
    }

    /// Frees the bitmaps of scaled text that `texts`, all there is, do not
    /// use, if those they use fit. Returns whether they do.
    pub fn fit<'a>(
        &mut self,
        texts: impl Iterator<Item = (&'a Fragment, Point)>,
        fonts: &'a Fonts,
        dpr: f64,
    ) -> Result<bool, EngineError> {
        let used = self.scaled_glyphs(texts, fonts, dpr);
        if used.values().sum::<u64>() > SCALED_GLYPH_BYTES {
            return Ok(false);
        }
        // Text that nothing scales can use bitmaps made for another scale
        // after the device scale changes.
        let unscaled = GlyphKey::units(dpr);
        let unused: Vec<_> = self
            .scaled
            .keys()
            .filter(|key| !used.contains_key(key))
            .copied()
            .collect();
        for key in unused {
            self.scaled_bytes -= self.scaled.remove(&key).expect("a sent glyph");
            if key.scale != unscaled {
                let key = ResourceKey::Glyph(key);
                self.send(ResourceUpdate::Free { key })?;
                self.sent.remove(&key);
            }
        }
        Ok(true)
    }

    /// Sends what the fragments draw with, each given with the origin of
    /// its space.
    pub fn prepare<'a>(
        &mut self,
        fragments: impl Iterator<Item = (&'a Fragment, Point)>,
        layout: &mut LayoutEngine,
        resources: Resources<'_>,
        dpr: f64,
    ) -> Result<(), EngineError> {
        let mut unsent = Vec::new();
        let mut images = Vec::new();
        let mut pending = HashSet::new();
        let catalog = layout.images();
        let mut add_image = |key: ImageKey, pending: &mut HashSet<ResourceKey>| {
            let resource = ResourceKey::Image(key);
            if !self.sent.contains(&resource) && pending.insert(resource) {
                images.push(key);
            }
        };
        for (fragment, origin) in fragments {
            for layer in &fragment.style.box_paint.backgrounds {
                if let BackgroundImage::Image(key) = layer.image {
                    add_image(key, &mut pending);
                }
            }
            match &fragment.content {
                FragmentContent::Image { key, .. } => add_image(*key, &mut pending),
                FragmentContent::Text(_) => {
                    for (key, font) in glyphs(fragment, origin, layout.fonts(), dpr) {
                        let resource = ResourceKey::Glyph(key);
                        if !self.sent.contains(&resource) && pending.insert(resource) {
                            let font = font.ok_or_else(|| {
                                EngineError::Resource(format!("missing font {}", key.font.0))
                            })?;
                            unsent.push((key, font));
                        }
                    }
                }
                _ => {}
            }
        }
        let (bitmaps, images): (Vec<_>, Vec<_>) = rayon::join(
            || {
                unsent
                    .into_par_iter()
                    .map_init(GlyphRasterizer::default, |raster, (key, font)| {
                        (key, raster.rasterize(key, font))
                    })
                    .collect()
            },
            || {
                images
                    .into_par_iter()
                    .map(|key| {
                        let bitmap = catalog
                            .bitmap(key)
                            .cloned()
                            .or_else(|| {
                                catalog
                                    .url(key)
                                    .and_then(|url| resources.get(url))
                                    .and_then(|resource| resource.decode_image())
                            })
                            .unwrap_or_else(transparent_image);
                        (key, bitmap)
                    })
                    .collect()
            },
        );
        // Install the exact prefix this snapshot needs before paint can read it.
        let unscaled = GlyphKey::units(dpr);
        for (key, update) in bitmaps {
            if key.scale != unscaled
                && let ResourceUpdate::PutGlyph { bitmap, .. } = &update
            {
                let bytes = bitmap.pixels.len() as u64;
                self.scaled.insert(key, bytes);
                self.scaled_bytes += bytes;
            }
            self.send(update)?;
            self.sent.insert(ResourceKey::Glyph(key));
        }
        for (key, bitmap) in images {
            self.send_image(layout.images_mut(), key, bitmap)?;
        }
        Ok(())
    }
}

fn transparent_image() -> Bitmap {
    Bitmap {
        size: [1, 1],
        stride: 4,
        format: BitmapFormat::Rgba8SrgbPremultiplied,
        pixels: [0; 4].into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vellium_types::render::resource_channel;

    #[test]
    fn canvas_release_uses_the_allocating_document() {
        let (sender, messages) = resource_channel();
        let mut child = Uploads::new(sender.child_document().unwrap());
        let mut parent = Uploads::new(sender);
        let node = NodeId::from_raw(7);
        parent.resize_canvas(node, [8, 4]).unwrap();
        child.release_canvas(node).unwrap();
        child.resize_canvas(node, [4, 2]).unwrap();
        parent.release_canvas(node).unwrap();
        child.release_canvas(node).unwrap();
        let messages: Vec<_> = messages.try_iter().collect();
        assert_eq!(messages.len(), 4);
        let free = ResourceUpdate::Free {
            key: ResourceKey::Canvas(node),
        };
        assert_eq!(messages[2].document, parent.document());
        assert_eq!(messages[2].update, free);
        assert_eq!(messages[3].document, child.document());
        assert_eq!(messages[3].update, free);
    }
}
