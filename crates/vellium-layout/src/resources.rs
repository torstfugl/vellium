// SPDX-License-Identifier: MIT

use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use vellium_assets::{ImageCatalog, Resources};
use vellium_text::{Fonts, GlyphRasterizer};
use vellium_types::{
    NodeId, Point,
    engine::EngineError,
    fragment::{
        BackgroundImage, Fragment, FragmentContent, FragmentId, FragmentTree, PositionedRun,
    },
    render::{
        Bitmap, BitmapFormat, FontInstanceId, GlyphKey, ImageKey, ResourceKey, ResourceSender,
        ResourceUpdate,
    },
};

use crate::{
    LayoutEngine, image_scale,
    text_scale::{MAX_SIZES, Near, NearChanges, run_scale},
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

/// A text that a transform scales, with where its space starts and its scale.
#[derive(Clone, Copy)]
pub(crate) struct ScaledText<'a> {
    pub fragment: &'a Fragment,
    pub origin: Point,
    pub scale: f32,
}

impl<'a> ScaledText<'a> {
    pub fn of(tree: &'a FragmentTree, near: &Near) -> Self {
        Self {
            fragment: &tree.nodes[&near.id],
            origin: near.origin,
            scale: near.scale,
        }
    }
}

/// The glyphs of a scaled text, as they were last counted.
struct Counted {
    origin: Point,
    scale: f32,
    glyphs: Box<[GlyphKey]>,
}

/// How often scaled text uses each glyph, while all of it fits at its best
/// size.
#[derive(Default)]
struct Counts {
    texts: FxHashMap<FragmentId, Counted>,
    uses: FxHashMap<GlyphKey, u32>,
}

pub(crate) struct Uploads {
    sender: ResourceSender,
    /// What [`Self::refit`] goes on from.
    counts: Option<Counts>,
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
    sent: FxHashSet<ResourceKey>,
    sent_fonts: FxHashSet<FontInstanceId>,
    font_bytes: FxHashMap<u64, Arc<[u8]>>,
    /// The device scale that the SVG images of the page were drawn for.
    image_dpr: Option<f64>,
}

impl Uploads {
    pub fn new(sender: ResourceSender) -> Self {
        Self {
            sender,
            counts: None,
            scaled: FxHashMap::default(),
            scaled_bytes: 0,
            fitted: None,
            wanted: Vec::new(),
            density: 0.5,
            sent: FxHashSet::default(),
            sent_fonts: FxHashSet::default(),
            font_bytes: FxHashMap::default(),
            image_dpr: None,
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

    /// Has all that the document uses be sent again. Its `canvases` are there
    /// at once, blank.
    pub fn restart(
        &mut self,
        size: impl Fn(NodeId) -> Option<[u32; 2]>,
    ) -> Result<Vec<NodeId>, EngineError> {
        if self.document() == vellium_types::DocumentId::ROOT {
            self.send(ResourceUpdate::Restart)?;
        }
        let sent = std::mem::take(&mut self.sent);
        self.sent_fonts.clear();
        self.scaled.clear();
        self.scaled_bytes = 0;
        self.fitted = None;
        self.counts = None;
        self.wanted.clear();
        let mut canvases = Vec::new();
        for key in sent {
            if let ResourceKey::Canvas(id) = key {
                self.resize_canvas(id, size(id).unwrap_or_default())?;
                canvases.push(id);
            }
        }
        canvases.sort_unstable();
        Ok(canvases)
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
        resources: Resources<'_>,
        used: Vec<ImageKey>,
    ) -> Result<(), EngineError> {
        for key in used {
            if self.sent.contains(&ResourceKey::Image(key)) {
                continue;
            }
            // One that loads again after a lost device draws nothing for now.
            let bitmap = catalog
                .bitmap(key, resources)
                .unwrap_or_else(transparent_image);
            self.send_image(catalog, key, bitmap)?;
        }
        Ok(())
    }

    /// Has the SVG images that a page draws at the scales `drawn` be sharp.
    fn size_images(
        &mut self,
        catalog: &mut ImageCatalog,
        resources: Resources<'_>,
        drawn: FxHashMap<ImageKey, [f64; 2]>,
        shrink: bool,
    ) -> Result<(), EngineError> {
        let mut made = Vec::new();
        let mut unused = Vec::new();
        for (key, scale) in drawn {
            if let Some((sized, last)) = catalog.page_scale(key, scale, shrink) {
                made.push((key, sized));
                unused.extend(last);
            }
        }
        made.sort_unstable_by_key(|(_, sized)| sized.0);
        let shared = &*catalog;
        let bitmaps: Vec<_> = made
            .par_iter()
            .map(|&(_, sized)| shared.bitmap(sized, resources))
            .collect();
        for ((key, sized), bitmap) in made.into_iter().zip(bitmaps) {
            // Without one the page draws it at its natural size.
            if let Some(bitmap) = bitmap {
                self.send_image(catalog, sized, bitmap)?;
                self.send(ResourceUpdate::SizeImage { key, sized })?;
            }
        }
        self.free_images(unused)
    }

    pub fn free_images(&mut self, unused: Vec<ImageKey>) -> Result<(), EngineError> {
        for key in unused.into_iter().map(ResourceKey::Image) {
            if self.sent.remove(&key) {
                self.send(ResourceUpdate::Free { key })?;
            }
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

    /// Frees the bitmaps of scaled text that `texts`, all there is, do not use,
    /// and notes which of theirs are missing. Does nothing and returns false if
    /// they take more than scaled text may.
    pub fn fit<'a>(
        &mut self,
        texts: impl Iterator<Item = ScaledText<'a>>,
        max_size: Option<f32>,
        fonts: &Fonts,
        dpr: f64,
    ) -> Result<bool, EngineError> {
        self.fitted = None;
        self.counts = None;
        let best = max_size == MAX_SIZES[0];
        let mut counts = Counts::default();
        let mut wanted = Vec::new();
        let mut bytes = 0;
        for text in texts {
            let mut glyphs = Vec::new();
            for (key, unmade) in self.glyphs_of(text, max_size, fonts, dpr) {
                if best {
                    glyphs.push(key);
                }
                let uses = counts.uses.entry(key).or_insert(0);
                *uses += 1;
                if *uses == 1 {
                    bytes += self.scaled.get(&key).copied().unwrap_or_else(|| {
                        wanted.push(key);
                        unmade
                    });
                }
            }
            if bytes > SCALED_GLYPH_BYTES {
                return Ok(false);
            }
            if best {
                let counted = Counted {
                    origin: text.origin,
                    scale: text.scale,
                    glyphs: glyphs.into(),
                };
                counts.texts.insert(text.fragment.id, counted);
            }
        }
        let unused = self
            .scaled
            .keys()
            .filter(|key| !counts.uses.contains_key(key));
        let unused = unused.copied().collect();
        // A glyph that is sent for other text has no bytes of its own to add
        // up again.
        let all_new = self.exchange(wanted, unused, dpr)?;
        self.fitted = best.then_some(dpr);
        self.counts = (best && all_new).then_some(counts);
        Ok(true)
    }

    /// [`Self::fit`] at the best size after one that fitted, which looks only
    /// at `changes` and at the texts among `made`, which it adds to them.
    /// Returns false if it takes a [`Self::fit`].
    pub fn refit(
        &mut self,
        changes: &mut NearChanges,
        made: &FxHashSet<FragmentId>,
        tree: &FragmentTree,
        fonts: &Fonts,
        dpr: f64,
    ) -> Result<bool, EngineError> {
        if !self.settled(dpr) {
            return Ok(false);
        }
        let Some(mut counts) = self.counts.take() else {
            return Ok(false);
        };
        let mut dropped = Vec::new();
        for id in &changes.gone {
            dropped.extend(counts.texts.remove(id).into_iter().flat_map(|t| t.glyphs));
        }
        // The text around these stayed as it was.
        let known: FxHashSet<_> = changes.added.iter().map(|near| near.id).collect();
        for &id in made.iter().filter(|id| !known.contains(id)) {
            if let Some(&Counted { origin, scale, .. }) = counts.texts.get(&id) {
                changes.added.push(Near { id, origin, scale });
            }
        }
        // Most of them are new after a zoom.
        if changes.added.len() > counts.texts.len() / 2 {
            return Ok(false);
        }
        let mut wanted = Vec::new();
        let mut bytes = self.scaled_bytes;
        for near in &changes.added {
            let mut glyphs = Vec::new();
            let text = ScaledText::of(tree, near);
            for (key, unmade) in self.glyphs_of(text, MAX_SIZES[0], fonts, dpr) {
                glyphs.push(key);
                let uses = counts.uses.entry(key).or_insert(0);
                *uses += 1;
                if *uses == 1 {
                    bytes += unmade;
                    wanted.push(key);
                }
            }
            let counted = Counted {
                origin: text.origin,
                scale: text.scale,
                glyphs: glyphs.into(),
            };
            let old = counts.texts.insert(near.id, counted);
            dropped.extend(old.into_iter().flat_map(|text| text.glyphs));
        }
        dropped.retain(|key| {
            let uses = counts.uses.get_mut(key).expect("a counted glyph");
            *uses -= 1;
            *uses == 0
        });
        for key in &dropped {
            counts.uses.remove(key);
            bytes -= self.scaled.get(key).copied().unwrap_or_default();
        }
        if bytes > SCALED_GLYPH_BYTES {
            return Ok(false);
        }
        let all_new = self.exchange(wanted, dropped, dpr)?;
        self.counts = all_new.then_some(counts);
        Ok(true)
    }

    /// The bitmap of each glyph of a text that has another size than unscaled
    /// text, with the bytes to expect of it while it is not made.
    fn glyphs_of(
        &self,
        text: ScaledText<'_>,
        max_size: Option<f32>,
        fonts: &Fonts,
        dpr: f64,
    ) -> impl Iterator<Item = (GlyphKey, u64)> {
        let density = self.density;
        let runs = match &text.fragment.content {
            FragmentContent::Text(runs) => &**runs,
            _ => &[],
        };
        runs.iter().flat_map(move |run| {
            let size = fonts.instance(run.font).map_or(0.0, |font| font.size);
            let raster = dpr * f64::from(run_scale(text.scale, size * dpr as f32, max_size));
            let units = GlyphKey::units(raster);
            let unmade = ((f64::from(size) * raster).powi(2) * density) as u64;
            let scaled = units != GlyphKey::units(dpr);
            let glyphs = scaled.then(|| glyphs(run, text.origin, units));
            glyphs.into_iter().flatten().map(move |key| (key, unmade))
        })
    }

    /// Notes the glyphs to make and frees the bitmaps of the `unused` ones.
    /// Tells whether all of `wanted` are to be made.
    fn exchange(
        &mut self,
        mut wanted: Vec<GlyphKey>,
        unused: Vec<GlyphKey>,
        dpr: f64,
    ) -> Result<bool, EngineError> {
        let all = wanted.len();
        // Text that nothing scales can use bitmaps made for another scale
        // after the device scale changes, and the other way round.
        wanted.retain(|&key| !self.sent.contains(&ResourceKey::Glyph(key)));
        let all_new = wanted.len() == all;
        self.wanted = wanted;
        for key in unused {
            self.scaled_bytes -= self.scaled.remove(&key).unwrap_or_default();
            if key.scale != GlyphKey::units(dpr) {
                let key = ResourceKey::Glyph(key);
                self.send(ResourceUpdate::Free { key })?;
                self.sent.remove(&key);
            }
        }
        Ok(all_new)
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
        // They hold once all that is wanted is made.
        let counts = self.counts.take();
        let mut unsent = Vec::new();
        let mut images = Vec::new();
        let mut vectors: FxHashMap<ImageKey, [f64; 2]> = FxHashMap::default();
        let mut pending = FxHashSet::default();
        let rescaled = self.image_dpr.replace(dpr) != Some(dpr);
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
        let mut add_image = |key: ImageKey, pending: &mut FxHashSet<ResourceKey>| {
            let resource = ResourceKey::Image(key);
            if !self.sent.contains(&resource) && pending.insert(resource) {
                images.push(key);
            }
        };
        let mut add_vector = |key: ImageKey, scale: Option<[f32; 2]>| {
            let Some(scale) = scale else { return };
            let most = vectors.entry(key).or_default();
            for (most, scale) in most.iter_mut().zip(scale) {
                *most = most.max(f64::from(scale) * dpr);
            }
        };
        for (fragment, origin) in fragments {
            for layer in &fragment.style.box_paint.backgrounds {
                if let BackgroundImage::Image(key) = layer.image {
                    add_image(key, &mut pending);
                    if let Some(natural) = catalog.vector_size(key) {
                        add_vector(key, image_scale::background(fragment, layer, natural));
                    }
                }
            }
            match &fragment.content {
                FragmentContent::Image { key, .. } => {
                    add_image(*key, &mut pending);
                    if let Some(natural) = catalog.vector_size(*key) {
                        add_vector(*key, image_scale::content(fragment, natural));
                    }
                }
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
                                .bitmap(key, resources)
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
        self.size_images(layout.images_mut(), resources, vectors, rescaled)?;
        self.counts = counts;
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
