// SPDX-License-Identifier: MIT

use std::{
    sync::{
        Arc,
        mpsc::{self, TryRecvError},
    },
    time::{Duration, Instant},
};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use vellium_assets::{ImageCatalog, PageImage, Resources};
use vellium_text::{Fonts, GlyphRasterizer};
use vellium_types::{
    NodeId, Point,
    engine::EngineError,
    fragment::{
        BackgroundImage, BackgroundLayer, Fragment, FragmentContent, FragmentId, FragmentTree,
        PaintValues, PositionedRun,
    },
    pages::IdSet,
    render::{
        Bitmap, BitmapFormat, FontInstanceId, FrameDemand, GlyphKey, ImageKey, ResourceKey,
        ResourceSender, ResourceUpdate,
    },
};

use crate::{
    LayoutEngine, image_scale,
    text_scale::{MAX_SIZES, Near, NearChanges, run_scale},
};

/// The most pixels of the SVG images that a transform enlarges. Beyond them
/// they are drawn less sharp.
const SCALED_IMAGE_PIXELS: f64 = (16 * 1024 * 1024) as f64;

/// How long the scale of an SVG image has to stay before it is drawn anew.
const REST: Duration = Duration::from_millis(100);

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
    !run.filled
        && (run.scale == 1.0 || GlyphKey::units(dpr * f64::from(run.scale)) == GlyphKey::units(dpr))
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

/// The most bytes of images to hold that nothing draws any more. One that comes
/// back after that is decoded again.
const UNUSED_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// The bytes of glyphs for text at its own size from which on those are freed
/// that no text has any more. A key takes room as well as its bitmap.
const FLAT_GLYPH_BYTES: u64 = 16 * 1024 * 1024;
const GLYPH_KEY_BYTES: u64 = 256;

/// What the page draws images in.
#[derive(Default)]
struct DrawnImages {
    of: FxHashMap<FragmentId, Box<[ImageKey]>>,
    uses: FxHashMap<ImageKey, u32>,
    /// The bytes of the uploaded ones.
    bytes: FxHashMap<ImageKey, u64>,
    /// Those that nothing draws any more, the oldest first.
    unused: Vec<ImageKey>,
    /// Whether there are more of those since the last look at them.
    more_unused: bool,
    /// Canvases can draw these again at any time.
    on_canvas: FxHashSet<ImageKey>,
}

impl DrawnImages {
    /// Notes the images that a fragment draws, or that it is gone.
    fn set(&mut self, id: FragmentId, images: &[ImageKey]) {
        if images.is_empty() && self.of.is_empty() {
            return;
        }
        for key in images {
            let uses = self.uses.entry(*key).or_default();
            *uses += 1;
            if *uses == 1 {
                self.unused.retain(|unused| unused != key);
            }
        }
        let old = match images {
            [] => self.of.remove(&id),
            _ => self.of.insert(id, images.into()),
        };
        for key in old.into_iter().flatten() {
            let uses = self.uses.get_mut(&key).expect("a counted image");
            *uses -= 1;
            if *uses == 0 {
                self.uses.remove(&key);
                self.unused.push(key);
                self.more_unused = true;
            }
        }
    }

    /// Takes the unused images that `goes` names, whatever they take.
    fn take_parts(&mut self, goes: impl Fn(ImageKey) -> bool) -> Vec<ImageKey> {
        if !self.more_unused {
            return Vec::new();
        }
        let bytes = &mut self.bytes;
        let parts = self.unused.extract_if(.., |key| {
            let goes = goes(*key);
            if goes {
                bytes.remove(key);
            }
            goes
        });
        parts.collect()
    }

    /// Takes the oldest unused images that go beyond `limit`, of those that
    /// `can_go`.
    fn take_unused(&mut self, limit: u64, can_go: impl Fn(ImageKey) -> bool) -> Vec<ImageKey> {
        if !std::mem::take(&mut self.more_unused) {
            return Vec::new();
        }
        let size = |key: &ImageKey| self.bytes.get(key).copied().unwrap_or_default();
        let mut held: u64 = self.unused.iter().map(size).sum();
        if held <= limit {
            return Vec::new();
        }
        let gone = self.unused.extract_if(.., |key| {
            let goes = held > limit && !self.on_canvas.contains(key) && can_go(*key);
            if goes {
                held -= self.bytes.remove(key).unwrap_or_default();
            }
            goes
        });
        gone.collect()
    }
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
    /// The bytes of the glyphs for text at its own size, and how many of them
    /// to free some at.
    flat_bytes: u64,
    flat_limit: u64,
    drawn: DrawnImages,
    sent_fonts: FxHashSet<FontInstanceId>,
    font_bytes: FxHashMap<u64, Arc<[u8]>>,
    unscaled: Unscaled,
    /// The SVG images that each fragment draws, with their scales in it.
    vectors: FxHashMap<FragmentId, Vec<(ImageKey, [f32; 2])>>,
    /// The scales by transforms that the SVG images were last sized for.
    image_scales: FxHashMap<FragmentId, f32>,
    /// When those last changed.
    zoomed: Option<Instant>,
    /// The device scale that they were sized for.
    image_dpr: Option<f64>,
    /// The larger ones that a worker draws.
    enlarging: Option<mpsc::Receiver<DrawnImage>>,
    /// Asks for a frame to show them in.
    pub demand: FrameDemand,
}

/// The glyphs of unscaled text that are sent. A page has the same few in all of
/// its text, and looking them up here is much cheaper than in a hash table.
#[derive(Default)]
struct Unscaled {
    scale: u32,
    fonts: FxHashMap<FontInstanceId, KnownGlyphs>,
}

impl Unscaled {
    fn use_scale(&mut self, scale: u32) {
        if self.scale != scale {
            self.fonts.clear();
            self.scale = scale;
        }
    }
}

/// A bit for each phase of each glyph.
#[derive(Default)]
struct KnownGlyphs(Vec<u64>);

impl KnownGlyphs {
    /// Returns whether the glyph is new.
    fn insert(&mut self, key: &GlyphKey) -> bool {
        // Fonts have no more glyphs than fit in 16 bits.
        let Ok(id) = u16::try_from(key.glyph_id) else {
            return true;
        };
        let bit = usize::from(id) * 4 + usize::from(key.phase[0]);
        let word = bit / 64;
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        let new = self.0[word] & (1 << (bit % 64)) == 0;
        self.0[word] |= 1 << (bit % 64);
        new
    }
}

type DrawnImage = (ImageKey, PageImage, Option<Bitmap>);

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
            flat_bytes: 0,
            flat_limit: FLAT_GLYPH_BYTES,
            drawn: DrawnImages::default(),
            sent_fonts: FxHashSet::default(),
            font_bytes: FxHashMap::default(),
            unscaled: Unscaled::default(),
            vectors: FxHashMap::default(),
            image_scales: FxHashMap::default(),
            zoomed: None,
            image_dpr: None,
            enlarging: None,
            demand: FrameDemand::default(),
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
        self.unscaled = Unscaled::default();
        self.scaled.clear();
        self.scaled_bytes = 0;
        self.flat_bytes = 0;
        self.drawn.bytes.clear();
        self.drawn.unused.clear();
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
            self.drawn.on_canvas.insert(key);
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

    /// How many pixels the page draws each SVG image with, for each one of its
    /// natural size, without transforms and with them.
    fn image_sizes(&self, catalog: &ImageCatalog, dpr: f64) -> FxHashMap<ImageKey, [[f64; 2]; 2]> {
        let mut most: FxHashMap<ImageKey, [[f64; 2]; 2]> = FxHashMap::default();
        for (id, images) in &self.vectors {
            // The GPU makes a smaller image from a larger one.
            let by = self.image_scales.get(id).map_or(1.0, |by| by.max(1.0));
            for (key, scale) in images {
                let [flat, scaled] = most.entry(*key).or_default();
                for i in 0..2 {
                    let own = f64::from(scale[i]) * dpr;
                    flat[i] = flat[i].max(own);
                    scaled[i] = scaled[i].max(own * f64::from(by));
                }
            }
        }
        let pixels = |(key, [flat, scaled]): (&ImageKey, &[[f64; 2]; 2])| {
            let [width, height] = catalog.vector_size(*key).filter(|_| flat != scaled)?;
            Some(f64::from(width) * scaled[0] * f64::from(height) * scaled[1])
        };
        let pixels: f64 = most.iter().filter_map(pixels).sum();
        let fit = (SCALED_IMAGE_PIXELS / pixels).sqrt().min(1.0);
        most.into_iter()
            .map(|(key, [flat, scaled])| {
                let scaled = [0, 1].map(|i| flat[i].max(scaled[i] * fit));
                (key, [flat, scaled])
            })
            .collect()
    }

    /// Has the SVG images be sharp at the scales that the page draws them at.
    /// An image that only a transform enlarges stays as it is until a zoom
    /// rests and a worker has drawn it anew, unless it is one of the `new`
    /// ones. Tells whether any of them changed.
    fn size_images(
        &mut self,
        catalog: &mut ImageCatalog,
        new: &FxHashSet<ImageKey>,
        dpr: f64,
    ) -> Result<bool, EngineError> {
        let shrink = self.image_dpr.replace(dpr) != Some(dpr);
        let sizes = self.image_sizes(catalog, dpr);
        let mut drawn = Vec::new();
        if let Some(enlarging) = self.enlarging.take() {
            let ended = loop {
                match enlarging.try_recv() {
                    Ok(image) => drawn.push(image),
                    Err(error) => break error == TryRecvError::Disconnected,
                }
            };
            drawn.retain(|(key, ..)| {
                let size = sizes.get(key);
                size.is_some_and(|[_, size]| catalog.page_image(*key, *size, false).is_some())
            });
            self.enlarging = (!ended).then_some(enlarging);
        }
        let mut changed = !drawn.is_empty();
        self.set_page_images(catalog, drawn)?;
        let mut now = Vec::new();
        let mut later = Vec::new();
        for (key, [flat, scaled]) in sizes {
            if let Some(image) = catalog.page_image(key, scaled, shrink) {
                let waits = !shrink && !new.contains(&key) && catalog.covers(key, flat);
                if waits { &mut later } else { &mut now }.push((key, image));
            }
        }
        now.sort_unstable_by_key(|(key, _)| key.0);
        changed |= !now.is_empty();
        let drawn = now
            .into_par_iter()
            .map(|(key, image)| {
                let bitmap = image.draw();
                (key, image, bitmap)
            })
            .collect();
        self.set_page_images(catalog, drawn)?;
        if self.enlarging.is_none() && !later.is_empty() {
            let zoomed = self.zoomed.map_or(REST, |zoomed| zoomed.elapsed());
            let rest = REST.saturating_sub(zoomed);
            if !rest.is_zero() {
                // The next frame after that starts it, with the sizes of then.
                later.clear();
            }
            later.sort_unstable_by_key(|(key, _)| key.0);
            self.enlarge(rest, later)?;
        }
        Ok(changed)
    }

    /// Draws SVG images on another thread after a `rest`, one after the other,
    /// which leaves the other cores to the page.
    fn enlarge(
        &mut self,
        rest: Duration,
        images: Vec<(ImageKey, PageImage)>,
    ) -> Result<(), EngineError> {
        let (send, drawn) = mpsc::channel();
        let demand = self.demand.clone();
        std::thread::Builder::new()
            .name("vellium-svg-images".into())
            .spawn(move || {
                std::thread::sleep(rest);
                for (key, image) in images {
                    let bitmap = image.draw();
                    if send.send((key, image, bitmap)).is_err() {
                        return;
                    }
                    demand.request_frame();
                }
                // The page may want other sizes by now.
                drop(send);
                demand.request_frame();
            })
            .map_err(|error| EngineError::Resource(error.to_string()))?;
        self.enlarging = Some(drawn);
        Ok(())
    }

    /// Whether a worker waits for a zoom to rest, or draws SVG images.
    pub fn is_enlarging(&self) -> bool {
        self.enlarging.is_some()
    }

    fn set_page_images(
        &mut self,
        catalog: &mut ImageCatalog,
        drawn: Vec<DrawnImage>,
    ) -> Result<(), EngineError> {
        for (key, image, bitmap) in drawn {
            let Some((sized, last)) = catalog.set_page_image(key, &image) else {
                continue;
            };
            // Without one the page draws it at its natural size.
            if let Some(bitmap) = bitmap {
                self.send_image(catalog, sized, bitmap)?;
                self.send(ResourceUpdate::SizeImage { key, sized })?;
            }
            self.free_images(last.into_iter().collect())?;
        }
        Ok(())
    }

    pub fn free_images(&mut self, unused: Vec<ImageKey>) -> Result<(), EngineError> {
        for key in unused {
            self.drawn.bytes.remove(&key);
            let key = ResourceKey::Image(key);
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
        // The smaller sizes the GPU draws it from take a third more.
        let bytes = bitmap.pixels.len() as u64 / 3 * 4;
        self.drawn.bytes.insert(key, bytes);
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
        made: &IdSet,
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
        for id in made.iter().map(FragmentId).filter(|id| !known.contains(id)) {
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
        runs.iter().filter(|run| !run.filled).flat_map(move |run| {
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

    /// Frees the images that go beyond what may be there without a use.
    fn free_unused_images(
        &mut self,
        catalog: &mut ImageCatalog,
        resources: Resources<'_>,
    ) -> Result<(), EngineError> {
        // Another drawing takes the place of an SVG in the page that changes.
        let parts = self.drawn.take_parts(|key| catalog.is_part(key));
        for key in parts {
            let sized = catalog.drop_part(key);
            self.free_images([Some(key), sized].into_iter().flatten().collect())?;
        }
        let can_go = |key| catalog.can_decode_again(key, resources);
        let mut gone = self.drawn.take_unused(UNUSED_IMAGE_BYTES, can_go);
        for index in 0..gone.len() {
            gone.extend(catalog.drop_page_image(gone[index]));
        }
        self.free_images(gone)
    }

    /// Whether to call [`Self::free_glyphs`].
    pub fn has_many_glyphs(&self) -> bool {
        self.flat_bytes > self.flat_limit
    }

    /// Frees the bitmaps of the glyphs that no text on the page has, given all
    /// fragments with the origins of their spaces.
    pub fn free_glyphs<'a>(
        &mut self,
        fragments: impl Iterator<Item = (&'a Fragment, Point)>,
        dpr: f64,
    ) -> Result<(), EngineError> {
        let mut used = FxHashSet::default();
        for (fragment, origin) in fragments {
            if let FragmentContent::Text(runs) = &fragment.content {
                for run in runs {
                    let scale = GlyphKey::units(dpr * f64::from(run.scale));
                    used.extend(glyphs(run, origin, scale));
                }
            }
        }
        let unused: Vec<_> = (self.sent.iter())
            .filter(|key| match key {
                // `fit` looks after the others.
                ResourceKey::Glyph(key) => !used.contains(key) && !self.scaled.contains_key(key),
                _ => false,
            })
            .copied()
            .collect();
        let sent = |key: &&ResourceKey| matches!(key, ResourceKey::Glyph(_));
        let before = self.sent.iter().filter(sent).count().max(1) as u64;
        // They are about the same size.
        self.flat_bytes -= self.flat_bytes / before * unused.len() as u64;
        self.flat_limit = FLAT_GLYPH_BYTES.max(2 * self.flat_bytes);
        // Those that go are to be sent again when they come back.
        self.unscaled = Unscaled::default();
        for key in unused {
            self.sent.remove(&key);
            self.send(ResourceUpdate::Free { key })?;
        }
        Ok(())
    }

    /// Sends what the fragments draw with, each text given with the origin of
    /// its space, and the glyphs that [`Self::fit`] found missing.
    pub fn prepare<'a>(
        &mut self,
        fragments: impl Iterator<Item = (&'a Fragment, Point)>,
        layout: &mut LayoutEngine,
        images_near: ImagesNear<'_>,
        resources: Resources<'_>,
        dpr: f64,
    ) -> Result<bool, EngineError> {
        // They hold once all that is wanted is made.
        let counts = self.counts.take();
        let mut unsent = Vec::new();
        let mut images = Vec::new();
        let mut pending = FxHashSet::default();
        let mut other_vectors = self.image_dpr != Some(dpr) || self.is_enlarging();
        for id in images_near.removed {
            other_vectors |= self.vectors.remove(&id).is_some();
            self.drawn.set(id, &[]);
        }
        let catalog = layout.images();
        let unscaled = GlyphKey::units(dpr);
        // After an error nothing counts as sent but what is in `sent`.
        let mut known = std::mem::take(&mut self.unscaled);
        known.use_scale(unscaled);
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
        for (fragment, origin) in fragments {
            let mut vectors = Vec::new();
            let mut drawn = Vec::new();
            for layer in image_layers(&fragment.style) {
                if let BackgroundImage::Image(key) = layer.image {
                    add_image(key, &mut pending);
                    drawn.push(key);
                    if let Some(natural) = catalog.vector_size(key) {
                        let scale = image_scale::background(fragment, layer, natural);
                        vectors.extend(scale.map(|scale| (key, scale)));
                    }
                }
            }
            if let Some(border) = &fragment.style.box_paint.border_image
                && let BackgroundImage::Image(key) = border.image
            {
                add_image(key, &mut pending);
                drawn.push(key);
                if catalog.vector_size(key).is_some() {
                    vectors.push((key, [1.0; 2]));
                }
            }
            match &fragment.content {
                FragmentContent::Image { key, .. } => {
                    add_image(*key, &mut pending);
                    drawn.push(*key);
                    if let Some(natural) = catalog.vector_size(*key) {
                        let scale = image_scale::content(fragment, natural);
                        vectors.extend(scale.map(|scale| (*key, scale)));
                    }
                }
                FragmentContent::Svg(svg) => {
                    for picture in &svg.pictures {
                        add_image(picture.key, &mut pending);
                        drawn.push(picture.key);
                        vectors.push((picture.key, [1.0; 2]));
                    }
                }
                FragmentContent::Text(runs) => {
                    for run in runs.iter().filter(|run| has_own_size(run, dpr)) {
                        let known = known.fonts.entry(run.font).or_default();
                        for key in glyphs(run, origin, unscaled) {
                            let resource = ResourceKey::Glyph(key);
                            if known.insert(&key)
                                && !self.sent.contains(&resource)
                                && pending.insert(resource)
                            {
                                add_glyph(key)?;
                            }
                        }
                    }
                }
                _ => {}
            }
            self.drawn.set(fragment.id, &drawn);
            other_vectors |= if vectors.is_empty() {
                self.vectors.remove(&fragment.id).is_some()
            } else {
                self.vectors.insert(fragment.id, vectors.clone()) != Some(vectors)
            };
        }
        // Most frames have nothing to make, and need not wait for a worker.
        let idle = unsent.is_empty() && images.is_empty();
        let new_images = images.iter().copied().collect();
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
            if let ResourceUpdate::PutGlyph { bitmap, .. } = &update {
                let bytes = bitmap.pixels.len() as u64;
                if key.scale == unscaled {
                    self.flat_bytes += bytes + GLYPH_KEY_BYTES;
                } else {
                    self.scaled.insert(key, bytes);
                    self.scaled_bytes += bytes;
                }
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
        self.free_unused_images(layout.images_mut(), resources)?;
        if !self.vectors.is_empty() && self.image_scales != *images_near.scales {
            self.image_scales.clone_from(images_near.scales);
            self.zoomed = Some(Instant::now());
            other_vectors = true;
        }
        let resized = other_vectors && self.size_images(layout.images_mut(), &new_images, dpr)?;
        self.counts = counts;
        self.unscaled = known;
        Ok(resized)
    }
}

/// What decides the sizes of SVG images besides the changed fragments.
pub(crate) struct ImagesNear<'a> {
    /// The scale by transforms of each box near the screen that draws an image,
    /// where that is not 1.
    pub scales: &'a FxHashMap<FragmentId, f32>,
    pub removed: &'a mut dyn Iterator<Item = FragmentId>,
}

/// The images that the backgrounds and the mask of a box can have.
pub(crate) fn image_layers(style: &PaintValues) -> impl Iterator<Item = &BackgroundLayer> {
    let mask = style.properties.mask.iter().flat_map(|mask| mask.iter());
    let masks = mask.filter_map(|layer| layer.image.as_ref());
    style.box_paint.backgrounds.iter().chain(masks)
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
