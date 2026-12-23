// SPDX-License-Identifier: MIT

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use vellium_assets::{ImageCatalog, Resources};
use vellium_text::{Fonts, GlyphRasterizer};
use vellium_types::{
    NodeId, Point,
    engine::EngineError,
    fragment::{BackgroundImage, Fragment, FragmentContent, PositionedRun},
    render::{
        Bitmap, BitmapFormat, FontInstanceId, GlyphKey, ImageKey, ResourceKey, ResourceSender,
        ResourceUpdate,
    },
};

use crate::{
    LayoutEngine,
    text_scale::{MAX_SIZES, run_scale},
};

/// The most bytes of glyph bitmaps to hold for text that a transform scales.
pub(crate) const SCALED_GLYPH_BYTES: u64 = 32 * 1024 * 1024;

/// The bitmap of each glyph of a run in a space that starts at `origin`.
fn glyphs(run: &PositionedRun, origin: Point, scale: u32) -> impl Iterator<Item = GlyphKey> {
    run.glyphs.iter().map(move |glyph| {
        let position = origin.offset(glyph.position);
        GlyphKey::at_unsnapped(run.font, glyph.glyph_id, position, scale)
    })
}

fn has_own_size(run: &PositionedRun, dpr: f64) -> bool {
    run.scale == 1.0 || GlyphKey::units(dpr * f64::from(run.scale)) == GlyphKey::units(dpr)
}

/// Whether [`Uploads::prepare`] has to look at a fragment. The glyphs of
/// scaled text come from [`Uploads::fit`].
pub(crate) fn draws_unscaled(fragment: &Fragment, dpr: f64) -> bool {
    match &fragment.content {
        FragmentContent::Text(runs) => runs.iter().any(|run| has_own_size(run, dpr)),
        _ => true,
    }
}

pub(crate) struct Uploads {
    sender: ResourceSender,
    /// The bytes of the glyphs sent for scaled text.
    scaled: FxHashMap<GlyphKey, u64>,
    scaled_bytes: u64,
    /// The device scale at which all scaled text last fitted at its best size.
    fitted: Option<f64>,
    /// The glyphs that scaled text needs and that are not sent yet.
    wanted: Vec<GlyphKey>,
    /// The bytes of a glyph not made yet for each square pixel of its font
    /// size.
    density: f64,
    sent: HashSet<ResourceKey>,
    sent_fonts: HashSet<FontInstanceId>,
    font_bytes: HashMap<u64, Arc<[u8]>>,
}

impl Uploads {
    pub fn new(sender: ResourceSender) -> Self {
        Self {
            sender,
            scaled: FxHashMap::default(),
            scaled_bytes: 0,
            fitted: None,
            wanted: Vec::new(),
            density: 0.5,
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

    /// Whether [`Self::fit`] would find nothing new for the texts it was last
    /// given.
    pub fn settled(&self, dpr: f64) -> bool {
        self.fitted == Some(dpr) && self.scaled_bytes <= SCALED_GLYPH_BYTES
    }

    /// Frees the bitmaps of scaled text that `texts`, all there is with the
    /// scale of each, do not use, and notes which of theirs are missing. Does
    /// nothing and returns false if they take more than scaled text may.
    pub fn fit<'a>(
        &mut self,
        texts: impl Iterator<Item = (&'a Fragment, Point, f32)>,
        max_size: Option<f32>,
        fonts: &Fonts,
        dpr: f64,
    ) -> Result<bool, EngineError> {
        let unscaled = GlyphKey::units(dpr);
        self.fitted = None;
        let mut used = FxHashSet::default();
        let mut wanted = Vec::new();
        let mut bytes = 0;
        for (fragment, origin, scale) in texts {
            let FragmentContent::Text(runs) = &fragment.content else {
                continue;
            };
            for run in runs {
                let size = fonts.instance(run.font).map_or(0.0, |font| font.size);
                let dpr = dpr * f64::from(run_scale(scale, size * dpr as f32, max_size));
                let units = GlyphKey::units(dpr);
                if units == unscaled {
                    continue;
                }
                let unmade = (f64::from(size) * dpr).powi(2) * self.density;
                for key in glyphs(run, origin, units) {
                    if !used.insert(key) {
                        continue;
                    }
                    bytes += self.scaled.get(&key).copied().unwrap_or_else(|| {
                        wanted.push(key);
                        unmade as u64
                    });
                }
                if bytes > SCALED_GLYPH_BYTES {
                    return Ok(false);
                }
            }
        }
        // Text that nothing scales can use bitmaps made for another scale
        // after the device scale changes, and the other way round.
        wanted.retain(|&key| !self.sent.contains(&ResourceKey::Glyph(key)));
        self.wanted = wanted;
        let unused: Vec<_> = self
            .scaled
            .keys()
            .filter(|key| !used.contains(key))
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
        self.fitted = (max_size == MAX_SIZES[0]).then_some(dpr);
        Ok(true)
    }

    /// Sends what the fragments draw with, each given with the origin of
    /// its space, and the glyphs that [`Self::fit`] found missing.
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
        let unscaled = GlyphKey::units(dpr);
        let mut add_glyph = |key: GlyphKey| {
            let font = layout.fonts().instance(key.font);
            let font =
                font.ok_or_else(|| EngineError::Resource(format!("missing font {}", key.font.0)))?;
            unsent.push((key, font));
            Ok::<_, EngineError>(())
        };
        for key in self.wanted.drain(..) {
            add_glyph(key)?;
        }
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
                FragmentContent::Text(runs) => {
                    let runs = runs.iter().filter(|run| has_own_size(run, dpr));
                    for key in runs.flat_map(|run| glyphs(run, origin, unscaled)) {
                        let resource = ResourceKey::Glyph(key);
                        if !self.sent.contains(&resource) && pending.insert(resource) {
                            add_glyph(key)?;
                        }
                    }
                }
                _ => {}
            }
        }
        // Most frames have nothing to make, and need not wait for a worker.
        let idle = unsent.is_empty() && images.is_empty();
        let (bitmaps, images): (Vec<_>, Vec<_>) = if idle {
            Default::default()
        } else {
            rayon::join(
                || {
                    // Each rasterizer has caches to fill, so share them among many.
                    let each = unsent.len().div_ceil(rayon::current_num_threads());
                    unsent
                        .into_par_iter()
                        .with_min_len(each)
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
            )
        };
        // Install the exact prefix this snapshot needs before paint can read it.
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
        if self.scaled_bytes > SCALED_GLYPH_BYTES {
            // Expect as much of the glyphs to come.
            let area = |key: &GlyphKey| {
                let size = layout.fonts().instance(key.font).map_or(0.0, |f| f.size);
                f64::from(size * key.raster_scale()).powi(2)
            };
            let area: f64 = self.scaled.keys().map(area).sum();
            self.density = self.density.max(self.scaled_bytes as f64 / area);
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
