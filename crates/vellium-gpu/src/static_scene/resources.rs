// SPDX-License-Identifier: MIT

use std::{
    cell::{Cell, RefCell},
    sync::{Arc, mpsc},
};

use vellium_canvas::Bitmap as CanvasBitmap;
use vello::peniko::{Blob, ImageAlphaType, ImageData, ImageFormat};

use rustc_hash::{FxHashMap, FxHashSet};

use guillotiere::{AllocId, AtlasAllocator, size2};
use vellium_types::{
    DocumentId, NodeId,
    render::{
        Bitmap, BitmapFormat, FontInstanceId, ImageKey, ResourceKey, ResourceMessage, ResourceSeq,
        ResourceUpdate,
    },
};
use wgpu::util::StagingBelt;

use super::effects::Effects;
use crate::{Error, extent};

#[derive(Clone, Debug)]
pub(super) struct Placement {
    texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub rect: [u32; 4],
    slot: Option<(usize, AllocId)>,
}

struct Page {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    allocator: AtlasAllocator,
    format: wgpu::TextureFormat,
    side: u32,
}

#[derive(Debug)]
pub(super) struct Resource {
    pub levels: Vec<Placement>,
    pub bearing: [i32; 2],
    /// See [`ResourceUpdate::PutGlyph`].
    pub enlarged: f32,
    pub coverage: bool,
    /// The size of the bitmap that was sent, which can be larger than the
    /// first level.
    pub sent: [u32; 2],
    /// The same SVG image at other sizes, the latest last.
    sized: Vec<ImageKey>,
    born: ResourceSeq,
    freed: Option<ResourceSeq>,
}

impl Resource {
    /// Whether any level lives in a shared atlas page rather than its own
    /// texture.
    fn owns_slot(&self) -> bool {
        self.levels.iter().any(|level| level.slot.is_some())
    }
}

struct CanvasVersion {
    born: ResourceSeq,
    freed: Option<ResourceSeq>,
    last_use: Cell<ResourceSeq>,
    bitmap: Option<CanvasBitmap>,
}

impl CanvasVersion {
    fn at(&self, prefix: ResourceSeq) -> Option<&CanvasBitmap> {
        if self.born > prefix || self.freed.is_some_and(|seq| prefix >= seq) {
            return None;
        }
        self.last_use.set(self.last_use.get().max(prefix));
        self.bitmap.as_ref()
    }

    fn resident_bytes(&self) -> u64 {
        match &self.bitmap {
            Some(CanvasBitmap::Resident(texture)) => {
                u64::from(texture.width()) * u64::from(texture.height()) * 4
            }
            _ => 0,
        }
    }
}

/// Size of the staging belt's chunks, and the largest upload that goes through
/// it. A staging belt keeps every chunk it ever grew for the life of the
/// window, and a chunk is as large as the biggest upload it served, so one
/// large image would leave its full size mapped. Larger uploads go through
/// `Queue::write_texture`, whose staging memory wgpu frees after the
/// submission.
const BELT_CHUNK: u64 = 1024 * 1024;

/// How much one submission uploads. More goes in several, so that the staging
/// memory of the first ones is free before the last are ready.
const UPLOAD_BATCH: u64 = 16 * 1024 * 1024;

/// The most that one submission leaves in the belt for the next ones. The
/// chunks of a larger one go once the GPU has copied them.
const BELT_KEPT: u64 = 2 * BELT_CHUNK;

pub(super) struct Resources {
    watermark: ResourceSeq,
    /// The last update applied that changes frames already drawn, other than
    /// in their canvases.
    changed: ResourceSeq,
    /// The last update applied to each canvas.
    drawn_canvases: FxHashMap<(DocumentId, NodeId), ResourceSeq>,
    floor: ResourceSeq,
    /// Where the resources start, or nothing before a new device gets any.
    start: Option<ResourceSeq>,
    entries: FxHashMap<(DocumentId, ResourceKey), Resource>,
    /// Whether any entry may be freed and still there.
    has_freed: bool,
    fonts: FxHashMap<(DocumentId, FontInstanceId), vellium_canvas::Font>,
    canvases: FxHashMap<(DocumentId, NodeId), Vec<CanvasVersion>>,
    pub canvas_bytes: u64,
    canvas_budget: u64,
    pub lost_canvases: RefCell<std::collections::BTreeSet<vellium_types::DocumentNode>>,
    canvas_states: FxHashMap<(DocumentId, NodeId), vellium_canvas::Context>,
    pages: Vec<Option<Page>>,
    belt: StagingBelt,
    /// The bytes staged for the next submission, and those of them in the belt.
    staged: u64,
    belted: u64,
}

/// One atlas page as the atlas overlay shows it.
pub(super) struct AtlasPage {
    pub view: wgpu::TextureView,
    /// An R8 glyph coverage page rather than a colour page.
    pub coverage: bool,
    /// The fraction of the page's area that is allocated.
    pub used: f32,
}

impl Resources {
    pub fn atlas_pages(&self) -> Vec<AtlasPage> {
        self.pages
            .iter()
            .flatten()
            .map(|page| {
                let mut allocated = 0u64;
                page.allocator.for_each_allocated_rectangle(|_, rectangle| {
                    let size = rectangle.size();
                    allocated += size.width.max(0) as u64 * size.height.max(0) as u64;
                });
                AtlasPage {
                    view: page.view.clone(),
                    coverage: page.format == wgpu::TextureFormat::R8Unorm,
                    used: (allocated as f64 / (f64::from(page.side).powi(2))) as f32,
                }
            })
            .collect()
    }

    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            watermark: ResourceSeq(0),
            changed: ResourceSeq(0),
            drawn_canvases: FxHashMap::default(),
            floor: ResourceSeq(0),
            start: Some(ResourceSeq(0)),
            entries: FxHashMap::default(),
            has_freed: false,
            fonts: FxHashMap::default(),
            canvases: FxHashMap::default(),
            canvas_bytes: 0,
            canvas_budget: super::tiles::TEXTURE_BUDGET,
            lost_canvases: Default::default(),
            canvas_states: FxHashMap::default(),
            pages: Vec::new(),
            belt: StagingBelt::new(device.clone(), BELT_CHUNK),
            staged: 0,
            belted: 0,
        }
    }

    /// Skips what comes before the next restart, after a lost device had the
    /// resources up to `applied`.
    pub fn await_restart(&mut self, applied: ResourceSeq) {
        self.watermark = applied;
        self.floor = applied;
        self.start = None;
    }

    /// The first prefix whose frames can be drawn.
    pub fn start(&self) -> Option<ResourceSeq> {
        self.start
    }

    fn restart(&mut self, canvas: &mut vellium_canvas::Renderer, seq: ResourceSeq) {
        let documents: FxHashSet<_> = (self.entries.keys().map(|key| key.0))
            .chain(self.canvases.keys().map(|key| key.0))
            .chain(self.fonts.keys().map(|key| key.0))
            .collect();
        for document in documents {
            canvas.retire_document(document);
        }
        self.entries.clear();
        self.has_freed = false;
        self.fonts.clear();
        self.canvases.clear();
        self.canvas_bytes = 0;
        self.canvas_states.clear();
        self.drawn_canvases.clear();
        self.lost_canvases.get_mut().clear();
        self.pages.clear();
        self.watermark = seq;
        self.floor = seq;
        self.start = Some(seq);
    }

    pub fn watermark(&self) -> ResourceSeq {
        self.watermark
    }

    pub fn changed(&self) -> ResourceSeq {
        self.changed
    }

    /// The canvases that look different after `seq`.
    pub fn canvases_since(&self, seq: ResourceSeq) -> FxHashSet<(DocumentId, NodeId)> {
        let drawn = self.drawn_canvases.iter();
        drawn
            .filter(|&(_, &last)| last > seq)
            .map(|(&canvas, _)| canvas)
            .collect()
    }

    pub fn texture_bytes(&self) -> u64 {
        let atlases: u64 = self
            .pages
            .iter()
            .flatten()
            .map(|page| {
                let bytes = if page.format == wgpu::TextureFormat::R8Unorm {
                    1
                } else {
                    4
                };
                u64::from(page.side).pow(2) * bytes
            })
            .sum();
        atlases
            + self.canvas_bytes
            + self
                .entries
                .values()
                .map(|resource| {
                    let bytes = if resource.coverage { 1 } else { 4 };
                    resource
                        .levels
                        .iter()
                        .filter(|level| level.slot.is_none())
                        .map(|level| u64::from(level.rect[2]) * u64::from(level.rect[3]) * bytes)
                        .sum::<u64>()
                })
                .sum::<u64>()
    }

    pub fn verify_prefix(&self, prefix: ResourceSeq) -> Result<(), Error> {
        if prefix < self.floor || prefix > self.watermark {
            return Err(format!(
                "frame resource prefix {} is outside {}..={}",
                prefix.0, self.floor.0, self.watermark.0
            )
            .into());
        }
        Ok(())
    }

    pub fn get(
        &self,
        document: DocumentId,
        key: ResourceKey,
        prefix: ResourceSeq,
    ) -> Result<&Resource, Error> {
        self.entries
            .get(&(document, key))
            .filter(|value| value.born <= prefix && value.freed.is_none_or(|seq| prefix < seq))
            .ok_or_else(|| format!("missing render resource {key:?} at prefix {}", prefix.0).into())
    }

    /// [`Self::get`] for what a drag image can show, which can outlive the
    /// bitmaps of the page it was taken from.
    pub fn get_kept(
        &self,
        document: DocumentId,
        key: ResourceKey,
        prefix: ResourceSeq,
    ) -> Result<Option<&Resource>, Error> {
        match self.get(document, key, prefix) {
            Err(_) if prefix < self.floor => Ok(None),
            found => found.map(Some),
        }
    }

    /// The bitmaps to draw an image of a page with, the largest first.
    pub fn image_levels<'a>(
        &'a self,
        document: DocumentId,
        image: &'a Resource,
        prefix: ResourceSeq,
    ) -> &'a [Placement] {
        let mut sizes = image.sized.iter().rev();
        let sized = sizes.find_map(|&key| self.get(document, ResourceKey::Image(key), prefix).ok());
        &sized.unwrap_or(image).levels
    }

    pub fn canvas(
        &self,
        document: DocumentId,
        id: NodeId,
        prefix: ResourceSeq,
    ) -> Option<&CanvasBitmap> {
        self.canvases
            .get(&(document, id))?
            .iter()
            .rev()
            .find_map(|v| v.at(prefix))
    }

    /// A spilled canvas displayed by the DOM needs a texture only for
    /// this scene. drawImage uses the host image directly instead.
    pub fn canvas_placement(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        document: DocumentId,
        id: NodeId,
        prefix: ResourceSeq,
    ) -> Option<Placement> {
        let bitmap = self.canvas(document, id, prefix)?;
        let [w, h] = bitmap.size();
        let texture = match bitmap {
            CanvasBitmap::Blank(_) => return None,
            CanvasBitmap::Resident(texture) => texture.clone(),
            CanvasBitmap::Spilled(image) => {
                let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                let texture = texture(device, [w, h], crate::SCENE_FORMAT);
                if pollster::block_on(scope.pop()).is_some() {
                    self.lost_canvases.borrow_mut().insert(document.node(id));
                    return None;
                }
                let upload = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                queue.write_texture(
                    texture.as_image_copy(),
                    image.data.data(),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(w * 4),
                        rows_per_image: None,
                    },
                    extent(w, h),
                );
                if pollster::block_on(upload.pop()).is_some() {
                    self.lost_canvases.borrow_mut().insert(document.node(id));
                    return None;
                }
                texture
            }
        };
        Some(Placement {
            view: texture.create_view(&Default::default()),
            texture,
            rect: [0, 0, w, h],
            slot: None,
        })
    }

    pub fn drain(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effects: &Effects,
        canvas: &mut vellium_canvas::Renderer,
        receiver: &mpsc::Receiver<ResourceMessage>,
    ) -> Result<ResourceSeq, Error> {
        self.apply(device, queue, effects, canvas, receiver.try_iter(), false)
    }

    pub fn apply(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effects: &Effects,
        canvas: &mut vellium_canvas::Renderer,
        messages: impl IntoIterator<Item = ResourceMessage>,
        frame_only: bool,
    ) -> Result<ResourceSeq, Error> {
        let mut encoder = None;
        let mut messages = messages.into_iter().peekable();
        let mut following = Vec::new();
        let result = (|| {
            while let Some(message) = messages.next() {
                following.clear();
                // Only the pinned frame can observe this range. Any other
                // update is a barrier: in particular another canvas might
                // sample the intermediate version.
                if frame_only && let ResourceUpdate::SubmitCanvas { id, .. } = &message.update {
                    let mut seq = message.seq;
                    while let Some(next) = messages.next_if(|next| {
                        next.document == message.document && seq.0.checked_add(1) == Some(next.seq.0)
                            && matches!(&next.update, ResourceUpdate::SubmitCanvas { id: target, .. } if target == id)
                    }) {
                        seq = next.seq;
                        if let ResourceUpdate::SubmitCanvas { stream, .. } = next.update {
                            following.push(stream);
                        }
                    }
                }
                let changes = message.update.changes_drawn_frames();
                let drawn = message.update.canvas().map(|id| (message.document, id));
                self.apply_one(
                    device,
                    queue,
                    effects,
                    canvas,
                    &mut encoder,
                    (message, &following),
                )?;
                if let Some(canvas) = drawn {
                    self.drawn_canvases.insert(canvas, self.watermark);
                } else if changes {
                    self.changed = self.watermark;
                }
                if self.staged >= UPLOAD_BATCH {
                    self.flush_uploads(device, queue, &mut encoder);
                }
            }
            Ok::<_, Error>(())
        })();
        self.flush_uploads(device, queue, &mut encoder);
        result.map(|()| self.watermark)
    }

    fn flush_uploads(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut Option<wgpu::CommandEncoder>,
    ) {
        if let Some(encoder) = encoder.take() {
            self.belt.finish();
            queue.submit([encoder.finish()]);
            self.staged = 0;
            if std::mem::take(&mut self.belted) > BELT_KEPT {
                self.belt = StagingBelt::new(device.clone(), BELT_CHUNK);
            } else {
                self.belt.recall();
            }
        }
    }

    fn apply_one(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effects: &Effects,
        canvas: &mut vellium_canvas::Renderer,
        encoder: &mut Option<wgpu::CommandEncoder>,
        (message, following): (ResourceMessage, &[Arc<[u8]>]),
    ) -> Result<(), Error> {
        let ResourceMessage {
            document,
            seq,
            update,
        } = message;
        if update == ResourceUpdate::Restart {
            // What is uploaded so far goes to pages that this drops.
            self.flush_uploads(device, queue, encoder);
            self.restart(canvas, seq);
            return Ok(());
        }
        if self.start.is_none() {
            self.watermark = ResourceSeq(seq.0 + following.len() as u64);
            return Ok(());
        }
        if self.watermark.0.checked_add(1) != Some(seq.0) {
            return Err(format!(
                "resource queue gap after {}, received {}",
                self.watermark.0, seq.0
            )
            .into());
        }
        let (key, bitmap, bearing, enlarged) = match update {
            ResourceUpdate::Restart => unreachable!("handled above"),
            ResourceUpdate::RetireDocument => {
                self.has_freed = true;
                for ((owner, _), resource) in &mut self.entries {
                    if *owner == document {
                        resource.freed.get_or_insert(seq);
                    }
                }
                for ((owner, _), versions) in &mut self.canvases {
                    if *owner == document
                        && let Some(latest) = versions.last_mut()
                    {
                        latest.freed.get_or_insert(seq);
                    }
                }
                self.canvas_states
                    .retain(|(owner, _), _| *owner != document);
                self.fonts.retain(|(owner, _), _| *owner != document);
                canvas.retire_document(document);
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::PutFont {
                id,
                bytes,
                index,
                size_bits,
                coords,
            } => {
                if self.fonts.contains_key(&(document, id)) {
                    return Err(format!("duplicate immutable canvas font {id:?}").into());
                }
                // Text without a size, or in a broken font, draws nothing.
                let size = f32::from_bits(size_bits);
                if let Ok(font) = vellium_canvas::Font::new(bytes, index, size, coords) {
                    self.fonts.insert((document, id), font);
                }
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::PutGlyph {
                key,
                bitmap,
                bearing,
                enlarged,
            } => (ResourceKey::Glyph(key), bitmap, bearing, enlarged),
            ResourceUpdate::PutImage { key, bitmap } => {
                (ResourceKey::Image(key), bitmap, [0, 0], 1.0)
            }
            ResourceUpdate::SizeImage { key, sized } => {
                let there = |sized: &ImageKey| {
                    self.entries
                        .contains_key(&(document, ResourceKey::Image(*sized)))
                };
                let id = (document, ResourceKey::Image(key));
                let image = self.entries.get(&id);
                let image = image.ok_or_else(|| format!("sizing of a missing image {key:?}"))?;
                let mut sizes = image.sized.clone();
                sizes.retain(there);
                sizes.push(sized);
                self.entries.get_mut(&id).expect("the image").sized = sizes;
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::PutGradient { key, ramp } => {
                (ResourceKey::Gradient(key), ramp, [0, 0], 1.0)
            }
            ResourceUpdate::Free {
                key: ResourceKey::Canvas(id),
            } => {
                if let Some(version) = self
                    .canvases
                    .get_mut(&(document, id))
                    .and_then(|items| items.last_mut())
                    && version.freed.is_none()
                {
                    version.freed = Some(seq);
                }
                self.canvas_states.remove(&(document, id));
                canvas.forget(document, vellium_canvas::Source::Canvas(id));
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::Free { key } => {
                let value = self
                    .entries
                    .get_mut(&(document, key))
                    .filter(|value| value.freed.is_none())
                    .ok_or_else(|| format!("free of missing render resource {key:?}"))?;
                value.freed = Some(seq);
                self.has_freed = true;
                if let ResourceKey::Image(key) = key
                    && let Ok(id) = u32::try_from(key.0)
                {
                    canvas.forget(document, vellium_canvas::Source::Decoded(id));
                }
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::ResizeCanvas { id, size } => {
                self.resize_canvas(device, canvas, document, id, size, seq);
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::SubmitCanvas { id, stream } => {
                // Images uploaded earlier in the prefix must reach the GPU
                // before the canvas samples them.
                self.flush_uploads(device, queue, encoder);
                let seq = ResourceSeq(seq.0 + following.len() as u64);
                let streams =
                    std::iter::once(stream.as_ref()).chain(following.iter().map(AsRef::as_ref));
                self.submit_canvas(device, queue, effects, canvas, (document, id, seq), streams);
                self.watermark = seq;
                return Ok(());
            }
        };
        if let (ResourceKey::Glyph(_) | ResourceKey::Image(_), Some(resource)) =
            (key, self.entries.get_mut(&(document, key)))
            && resource.freed.is_some()
        {
            // A key names the same bitmap for good.
            resource.freed = None;
            self.watermark = seq;
            return Ok(());
        }
        if self.entries.contains_key(&(document, key)) {
            return Err(format!("duplicate immutable render resource {key:?}").into());
        }
        let glyph = matches!(key, ResourceKey::Glyph(_));
        let coverage = bitmap.format == BitmapFormat::R8Coverage;
        let gradient = matches!(key, ResourceKey::Gradient(_));
        if (!glyph && coverage) || (gradient && bitmap.size[1] != 1) {
            return Err(format!("invalid bitmap format or size for {key:?}").into());
        }
        validate_bitmap(&bitmap)?;
        let sent = bitmap.size;
        let bitmap = within_limit(device, bitmap);
        let mut levels = Vec::new();
        if !bitmap.size.contains(&0) {
            let encoder =
                encoder.get_or_insert_with(|| device.create_command_encoder(&Default::default()));
            let max_page = if glyph { 2048 } else { 4096 };
            let mut bitmap = bitmap;
            loop {
                let atlas = glyph || gradient || bitmap.size.iter().all(|&n| n <= 512);
                match self.upload(device, queue, encoder, &bitmap, atlas.then_some(max_page)) {
                    Ok(place) => levels.push(place),
                    Err(err) => {
                        self.release(levels);
                        return Err(err);
                    }
                }
                if glyph || gradient || bitmap.size == [1, 1] {
                    break;
                }
                bitmap = half_size(&bitmap);
            }
        }
        self.entries.insert(
            (document, key),
            Resource {
                levels,
                bearing,
                enlarged,
                coverage,
                sent,
                sized: Vec::new(),
                born: seq,
                freed: None,
            },
        );
        self.watermark = seq;
        Ok(())
    }

    fn resize_canvas(
        &mut self,
        device: &wgpu::Device,
        canvas: &mut vellium_canvas::Renderer,
        document: DocumentId,
        id: NodeId,
        size: [u32; 2],
        seq: ResourceSeq,
    ) {
        self.canvas_states
            .insert((document, id), vellium_canvas::Context::default());
        let target = crate::validate_extent(device, size)
            .is_ok()
            .then_some(CanvasBitmap::Blank(size));
        if target.is_none() && !size.contains(&0) {
            self.lost_canvases.get_mut().insert(document.node(id));
        }
        self.add_canvas_version(canvas, document, id, seq, target);
    }

    fn add_canvas_version(
        &mut self,
        canvas: &mut vellium_canvas::Renderer,
        document: DocumentId,
        id: NodeId,
        seq: ResourceSeq,
        bitmap: Option<CanvasBitmap>,
    ) {
        canvas.forget(document, vellium_canvas::Source::Canvas(id));
        let versions = self.canvases.entry((document, id)).or_default();
        if let Some(previous) = versions.last_mut().filter(|v| v.freed.is_none()) {
            previous.freed = Some(seq);
        }
        let version = CanvasVersion {
            bitmap,
            born: seq,
            freed: None,
            last_use: Cell::new(seq),
        };
        self.canvas_bytes += version.resident_bytes();
        versions.push(version);
    }

    // Reclaim a batch at a time so a run of small allocations does not
    // sort the whole cache for each new bitmap. Preserve every version
    // still readable by an older frame, including versions of freed nodes.
    fn spill_canvases(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        canvas: &mut vellium_canvas::Renderer,
    ) {
        if self.canvas_bytes <= self.canvas_budget {
            return;
        }
        let mut cold: Vec<_> = self
            .canvases
            .iter_mut()
            .flat_map(|(&key, versions)| {
                versions
                    .iter_mut()
                    .filter(|v| v.resident_bytes() > 0)
                    .map(move |v| (key, v))
            })
            .collect();
        cold.sort_unstable_by_key(|(_, v)| (v.last_use.get(), v.born));
        for ((document, id), version) in cold {
            if self.canvas_bytes <= self.canvas_budget - self.canvas_budget / 8 {
                break;
            }
            let Some(CanvasBitmap::Resident(texture)) = &version.bitmap else {
                continue;
            };
            let (width, height) = (texture.width(), texture.height());
            let bytes = version.resident_bytes();
            let pixels = crate::readback_rgba(device, queue, texture);
            canvas.forget(document, vellium_canvas::Source::Canvas(id));
            version.bitmap = match pixels {
                Ok(rgba) => Some(CanvasBitmap::Spilled(ImageData {
                    data: Blob::new(Arc::new(rgba)),
                    width,
                    height,
                    format: ImageFormat::Rgba8,
                    alpha_type: ImageAlphaType::Alpha,
                })),
                Err(err) => {
                    eprintln!("vellium-gpu: cannot preserve canvas {id:?}: {err}");
                    self.lost_canvases.get_mut().insert(document.node(id));
                    None
                }
            };
            self.canvas_bytes -= bytes;
        }
    }

    fn submit_canvas<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effects: &Effects,
        canvas: &mut vellium_canvas::Renderer,
        owner: (DocumentId, NodeId, ResourceSeq),
        streams: impl Iterator<Item = &'a [u8]>,
    ) {
        let (document, id, seq) = owner;
        let inputs = CanvasInputs {
            document,
            entries: &self.entries,
            fonts: &self.fonts,
            canvases: &self.canvases,
            prefix: self.watermark,
            device,
            queue,
            effects,
        };
        let Some(bitmap) = inputs.canvas(id) else {
            return;
        };
        let state = self.canvas_states.entry((document, id)).or_default();
        // wgpu otherwise panics on allocation failure. A failed texture
        // can produce follow-up validation errors before the scope pops.
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = canvas.submit(document, id, state, bitmap, streams, &inputs);
        let invalid = pollster::block_on(validation.pop());
        if let Some(error) = pollster::block_on(oom.pop()) {
            eprintln!("vellium-gpu: lost canvas {id:?}: {error}");
            canvas.release_vello();
            self.lost_canvases.get_mut().insert(document.node(id));
            self.add_canvas_version(canvas, document, id, seq, None);
            return;
        }
        let drawn = invalid.map_or(result, |error| Err(error.into()));
        match drawn {
            Ok(None) => {}
            Ok(Some(texture)) => {
                let bitmap = Some(CanvasBitmap::Resident(texture));
                self.add_canvas_version(canvas, document, id, seq, bitmap);
                self.spill_canvases(device, queue, canvas);
            }
            // The canvas stays as it was, and so does the rest of the window.
            Err(error) => eprintln!("vellium-gpu: cannot draw on canvas {id:?}: {error}"),
        }
    }

    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bitmap: &Bitmap,
        page: Option<u32>,
    ) -> Result<Placement, Error> {
        let format = match bitmap.format {
            BitmapFormat::R8Coverage => wgpu::TextureFormat::R8Unorm,
            BitmapFormat::Rgba8SrgbPremultiplied => crate::SCENE_FORMAT,
        };
        let [width, height] = bitmap.size;
        let limit = device.limits().max_texture_dimension_2d;
        let atlas_side = page
            .map(|side| side.min(limit))
            .filter(|&side| width <= side && height <= side);
        let (texture, placement) = if let Some(side) = atlas_side {
            self.place(device, format, bitmap.size, side)?
        } else {
            let texture = texture(device, bitmap.size, format);
            let view = texture.create_view(&Default::default());
            (
                texture.clone(),
                Placement {
                    texture,
                    view,
                    rect: [0, 0, width, height],
                    slot: None,
                },
            )
        };
        let bytes = width * bytes_per_pixel(bitmap.format);
        let stride = bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let length = u64::from(stride) * u64::from(height);
        if length > device.limits().max_buffer_size {
            self.release([placement]);
            return Err("bitmap exceeds the GPU staging buffer limit".into());
        }
        let [x, y, ..] = placement.rect;
        self.staged += length;
        if !fits_belt(length) {
            // The data is queued ahead of the next submission, which is also
            // where the encoder's own copies run; no placement overlaps another.
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &bitmap.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bitmap.stride),
                    rows_per_image: Some(height),
                },
                extent(width, height),
            );
            return Ok(placement);
        }
        self.belted += length;
        let slice = self.belt.allocate(
            wgpu::BufferSize::new(length).expect("non-empty bitmap"),
            wgpu::BufferSize::new(u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)).unwrap(),
        );
        {
            let mut mapped = slice.get_mapped_range_mut()?;
            for row in 0..height as usize {
                let src = row * bitmap.stride as usize;
                let dst = row * stride as usize;
                mapped
                    .slice(dst..dst + bytes as usize)
                    .copy_from_slice(&bitmap.pixels[src..src + bytes as usize]);
            }
        }
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: slice.buffer(),
                layout: wgpu::TexelCopyBufferLayout {
                    offset: slice.offset(),
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(height),
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            extent(width, height),
        );
        Ok(placement)
    }

    fn place(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        [width, height]: [u32; 2],
        max_side: u32,
    ) -> Result<(wgpu::Texture, Placement), Error> {
        let size = size2(width as i32, height as i32);
        let mut candidates: Vec<(u32, usize)> = self
            .pages
            .iter()
            .enumerate()
            .filter_map(|(index, page)| {
                page.as_ref().and_then(|page| {
                    (page.format == format && page.side >= width && page.side >= height)
                        .then_some((page.side, index))
                })
            })
            .collect();
        candidates.sort_unstable_by_key(|(side, _)| *side);
        for (_, index) in candidates {
            let Some(page) = self.pages[index].as_mut() else {
                continue;
            };
            let Some(allocation) = page.allocator.allocate(size) else {
                continue;
            };
            let origin = allocation.rectangle.min;
            return Ok((
                page.texture.clone(),
                Placement {
                    texture: page.texture.clone(),
                    view: page.view.clone(),
                    rect: [origin.x as u32, origin.y as u32, width, height],
                    slot: Some((index, allocation.id)),
                },
            ));
        }

        let side = page_side(width, height, max_side);
        if side < width || side < height {
            return Err("atlas entry exceeds its page".into());
        }
        let texture = texture(device, [side, side], format);
        let view = texture.create_view(&Default::default());
        let mut allocator = AtlasAllocator::new(size2(side as i32, side as i32));
        let allocation = allocator
            .allocate(size)
            .ok_or("atlas entry exceeds its page")?;
        let origin = allocation.rectangle.min;
        let index = self
            .pages
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.pages.len());
        let page_texture = texture.clone();
        let page_view = view.clone();
        let page = Page {
            texture,
            view,
            allocator,
            format,
            side,
        };
        if index == self.pages.len() {
            self.pages.push(Some(page));
        } else {
            self.pages[index] = Some(page);
        }
        Ok((
            page_texture.clone(),
            Placement {
                texture: page_texture,
                view: page_view,
                rect: [origin.x as u32, origin.y as u32, width, height],
                slot: Some((index, allocation.id)),
            },
        ))
    }

    fn release(&mut self, placements: impl IntoIterator<Item = Placement>) {
        for placement in placements {
            if let Some((page, slot)) = placement.slot
                && let Some(Some(page)) = self.pages.get_mut(page)
            {
                page.allocator.deallocate(slot);
            }
        }
    }

    fn drop_empty_pages(&mut self) {
        for page in &mut self.pages {
            if page.as_ref().is_some_and(|page| page.allocator.is_empty()) {
                *page = None;
            }
        }
    }

    /// Drop the resources freed at or before `watermark`.
    ///
    /// Only an atlas slot can be reused while the GPU still reads it, so the
    /// call waits, and only for `last_submission` (the newest frame, which
    /// every earlier one precedes), when a freed resource owns a slot. A freed
    /// stand-alone texture needs no wait: wgpu keeps it alive until the work
    /// that uses it has finished.
    pub fn retire_before(
        &mut self,
        device: &wgpu::Device,
        watermark: ResourceSeq,
        last_submission: Option<&wgpu::SubmissionIndex>,
    ) -> Result<(), Error> {
        self.verify_prefix(watermark)?;
        let mut keys = Vec::new();
        if std::mem::take(&mut self.has_freed) {
            for (key, value) in &self.entries {
                match value.freed {
                    Some(seq) if seq <= watermark => keys.push(*key),
                    Some(_) => self.has_freed = true,
                    None => {}
                }
            }
        }
        if needs_wait(keys.iter().map(|key| self.entries[key].owns_slot()))
            && let Some(submission) = last_submission
        {
            // The resources are still there if the wait fails.
            self.has_freed = true;
            device.poll(wgpu::PollType::Wait {
                submission_index: Some(submission.clone()),
                timeout: Some(crate::submission_timeout(device.adapter_info().device_type)),
            })?;
        }
        for key in keys {
            let resource = self.entries.remove(&key).expect("retired key is present");
            self.release(resource.levels);
        }
        self.canvases.retain(|_, versions| {
            versions.retain(|version| {
                let keep = version.freed.is_none_or(|seq| watermark < seq);
                if !keep {
                    self.canvas_bytes -= version.resident_bytes();
                }
                keep
            });
            !versions.is_empty()
        });
        let canvases = &self.canvases;
        self.drawn_canvases
            .retain(|id, last| *last > watermark || canvases.contains_key(id));
        self.floor = watermark;
        self.drop_empty_pages();
        Ok(())
    }
}

/// Whether an upload of `length` staged bytes goes through the staging belt.
fn fits_belt(length: u64) -> bool {
    length <= BELT_CHUNK
}

/// Whether retiring resources must wait for the GPU, given for each whether
/// it owns an atlas slot.
fn needs_wait(owns_slot: impl IntoIterator<Item = bool>) -> bool {
    owns_slot.into_iter().any(|owns| owns)
}

/// The smallest power-of-two page side that can hold `width`×`height`,
/// never below 1024 or above `max_side`.
fn page_side(width: u32, height: u32, max_side: u32) -> u32 {
    width
        .max(height)
        .max(1024)
        .checked_next_power_of_two()
        .unwrap_or(max_side)
        .min(max_side)
}

struct CanvasInputs<'a> {
    document: DocumentId,
    entries: &'a FxHashMap<(DocumentId, ResourceKey), Resource>,
    fonts: &'a FxHashMap<(DocumentId, FontInstanceId), vellium_canvas::Font>,
    canvases: &'a FxHashMap<(DocumentId, NodeId), Vec<CanvasVersion>>,
    prefix: ResourceSeq,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    effects: &'a Effects,
}

impl CanvasInputs<'_> {
    fn canvas(&self, id: NodeId) -> Option<&CanvasBitmap> {
        self.canvases
            .get(&(self.document, id))?
            .iter()
            .rev()
            .find_map(|v| v.at(self.prefix))
    }

    fn live(&self, version: &Resource) -> bool {
        version.born <= self.prefix && version.freed.is_none_or(|seq| self.prefix < seq)
    }
}

impl vellium_canvas::Inputs for CanvasInputs<'_> {
    fn font(&self, id: FontInstanceId) -> Option<vellium_canvas::Font> {
        self.fonts.get(&(self.document, id)).cloned()
    }

    fn canvas_bitmap(&self, id: NodeId) -> Option<&CanvasBitmap> {
        self.canvas(id)
    }

    fn image(&self, source: vellium_canvas::Source) -> Option<vellium_canvas::Image> {
        let (placed, natural, premultiplied) = match source {
            vellium_canvas::Source::Canvas(id) => {
                let CanvasBitmap::Resident(texture) = self.canvas(id)? else {
                    return None;
                };
                return Some(vellium_canvas::Image {
                    texture: texture.clone(),
                    origin: [0, 0],
                    size: [texture.width(), texture.height()],
                    natural: [texture.width(), texture.height()],
                    premultiplied: false,
                });
            }
            vellium_canvas::Source::Decoded(id) => {
                let entry = self
                    .entries
                    .get(&(self.document, ResourceKey::Image(ImageKey(u64::from(id)))))?;
                if !self.live(entry) {
                    return None;
                }
                (entry.levels.first()?, entry.sent, true)
            }
        };
        let [x, y, width, height] = placed.rect;
        Some(vellium_canvas::Image {
            texture: placed.texture.clone(),
            origin: [x, y],
            size: [width, height],
            natural,
            premultiplied,
        })
    }

    fn colorize_text(
        &self,
        mask: wgpu::Texture,
        paint: vellium_canvas::TextPaint,
    ) -> wgpu::Texture {
        self.effects
            .canvas_text_coverage(self.device, self.queue, mask, paint)
    }

    fn filter(
        &self,
        source: wgpu::Texture,
        filters: &[vellium_types::fragment::Filter],
    ) -> wgpu::Texture {
        self.effects
            .canvas_filter(self.device, self.queue, source, filters)
    }
}

fn bytes_per_pixel(format: BitmapFormat) -> u32 {
    match format {
        BitmapFormat::R8Coverage => 1,
        BitmapFormat::Rgba8SrgbPremultiplied => 4,
    }
}

/// A smaller copy of a bitmap that is too large for a texture.
fn within_limit(device: &wgpu::Device, bitmap: Bitmap) -> Bitmap {
    let limits = device.limits();
    let limit = limits.max_texture_dimension_2d;
    let mut size = bitmap.size.map(|side| side.min(limit));
    let bytes = |[width, height]: [u32; 2]| {
        let row = u64::from(width * bytes_per_pixel(bitmap.format));
        row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT.into()) * u64::from(height)
    };
    while bytes(size) > limits.max_buffer_size {
        size = size.map(|side| (side / 2).max(1));
    }
    if size == bitmap.size {
        return bitmap;
    }
    resized(&bitmap, size)
}

fn validate_bitmap(bitmap: &Bitmap) -> Result<(), Error> {
    let [width, height] = bitmap.size;
    if bitmap.size.contains(&0) && !bitmap.pixels.is_empty() {
        return Err(format!("invalid bitmap dimensions {width}×{height}").into());
    }
    if bitmap.size.contains(&0) {
        return Ok(());
    }
    let row = width * bytes_per_pixel(bitmap.format);
    let required = u64::from(height - 1) * u64::from(bitmap.stride) + u64::from(row);
    if bitmap.stride < row || (bitmap.pixels.len() as u64) < required {
        return Err("bitmap stride or storage is too short".into());
    }
    Ok(())
}

pub(super) fn texture(
    device: &wgpu::Device,
    [w, h]: [u32; 2],
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("vellium resource texture"),
        size: extent(w, h),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn half_size(bitmap: &Bitmap) -> Bitmap {
    resized(bitmap, bitmap.size.map(|side| (side / 2).max(1)))
}

/// A bitmap of a smaller size, each pixel of which is the mean of those it
/// stands for.
fn resized(bitmap: &Bitmap, size: [u32; 2]) -> Bitmap {
    let pixels = match bitmap.format {
        BitmapFormat::R8Coverage => means::<1>(bitmap, size),
        BitmapFormat::Rgba8SrgbPremultiplied => means::<4>(bitmap, size),
    };
    Bitmap {
        size,
        stride: size[0] * bytes_per_pixel(bitmap.format),
        format: bitmap.format,
        pixels: pixels.into(),
    }
}

fn means<const CHANNELS: usize>(bitmap: &Bitmap, size: [u32; 2]) -> Vec<u8> {
    let [width, height] = bitmap.size.map(|side| side as usize);
    let [w, h] = size.map(|side| side as usize);
    let mut pixels = Vec::with_capacity(w * h * CHANNELS);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; CHANNELS];
            let mut count = 0;
            for sy in y * height / h..(y + 1) * height / h {
                for sx in x * width / w..(x + 1) * width / w {
                    let at = sy * bitmap.stride as usize + sx * CHANNELS;
                    for (sum, value) in sum.iter_mut().zip(&bitmap.pixels[at..at + CHANNELS]) {
                        *sum += u32::from(*value);
                    }
                    count += 1;
                }
            }
            pixels.extend(sum.map(|value| ((value + count / 2) / count) as u8));
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StaticRenderer;
    use std::sync::Arc;

    fn shaped_draw(mode: u32) -> Arc<[u8]> {
        let mut stream = Vec::from(b"JCV1");
        stream.extend(60u32.to_le_bytes());
        stream.extend(1u32.to_le_bytes());
        stream.extend([24u8, 0, 0, 0]);
        stream.extend(40u32.to_le_bytes());
        stream.extend(mode.to_le_bytes());
        stream.extend(1u32.to_le_bytes());
        stream.extend(1u64.to_le_bytes());
        stream.extend(1u32.to_le_bytes());
        stream.extend(36u32.to_le_bytes()); // 'A' in Liberation Mono.
        stream.extend(8.0f64.to_le_bytes());
        stream.extend(32.0f64.to_le_bytes());
        stream.into()
    }

    #[test]
    fn only_uploads_that_fit_one_chunk_use_the_staging_belt() {
        assert!(fits_belt(1));
        assert!(fits_belt(BELT_CHUNK));
        assert!(!fits_belt(BELT_CHUNK + 1));
    }

    #[test]
    fn retiring_waits_only_when_a_freed_resource_owns_an_atlas_slot() {
        assert!(!needs_wait([]));
        assert!(!needs_wait([false, false]));
        assert!(needs_wait([false, true]));
    }

    #[test]
    fn page_sides_start_at_1024_and_stay_within_the_maximum() {
        assert_eq!(page_side(1, 1, 4096), 1024);
        assert_eq!(page_side(512, 512, 4096), 1024);
        assert_eq!(page_side(1024, 1024, 4096), 1024);
        assert_eq!(page_side(1025, 1, 4096), 2048);
        assert_eq!(page_side(2048, 2048, 2048), 2048);
        assert_eq!(page_side(3000, 1, 2048), 2048);
    }

    #[test]
    fn atlas_pages_start_at_1024_and_drop_empty_pages() {
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        let (sender, receiver) = vellium_types::render::resource_channel();
        let key = ImageKey(91);
        let side = 512;
        sender
            .send(ResourceUpdate::PutImage {
                key,
                bitmap: Bitmap {
                    size: [side, side],
                    stride: side * 4,
                    format: BitmapFormat::Rgba8SrgbPremultiplied,
                    pixels: vec![0u8; (side * side * 4) as usize].into(),
                },
            })
            .unwrap();
        gpu.drain_resources(&receiver).unwrap();
        assert_eq!(gpu.resources.texture_bytes(), 4 * 1024 * 1024);
        assert!(
            gpu.resources
                .pages
                .iter()
                .flatten()
                .all(|page| page.side == 1024)
        );

        sender
            .send(ResourceUpdate::Free {
                key: ResourceKey::Image(key),
            })
            .unwrap();
        let prefix = gpu.drain_resources(&receiver).unwrap();
        gpu.retire_resources(prefix).unwrap();
        assert_eq!(gpu.resources.texture_bytes(), 0);
        assert!(gpu.resources.pages.iter().all(Option::is_none));
    }

    #[test]
    fn an_image_too_large_for_a_texture_is_smaller_in_one() {
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        let limit = gpu.device().limits().max_texture_dimension_2d;
        let (sender, receiver) = vellium_types::render::resource_channel();
        let size = [limit * 2, 2];
        let row = [[200u8, 0, 0, 200], [100, 0, 0, 100]].concat();
        let update = ResourceUpdate::PutImage {
            key: ImageKey(5),
            bitmap: Bitmap {
                size,
                stride: size[0] * 4,
                format: BitmapFormat::Rgba8SrgbPremultiplied,
                pixels: row.repeat((limit * 2) as usize).into(),
            },
        };
        let last = sender.send(update).unwrap();
        gpu.drain_resources(&receiver).unwrap();
        let key = ResourceKey::Image(ImageKey(5));
        let image = gpu.resources.get(DocumentId::ROOT, key, last).unwrap();
        assert_eq!(image.sent, size);
        assert_eq!(image.levels[0].rect[2..], [limit, 2]);
    }

    #[test]
    fn a_smaller_bitmap_has_the_mean_of_the_pixels() {
        let bitmap = Bitmap {
            size: [5, 1],
            stride: 5,
            format: BitmapFormat::R8Coverage,
            pixels: [10, 20, 30, 50, 90].as_slice().into(),
        };
        let half = resized(&bitmap, [2, 1]);
        assert_eq!((half.stride, &*half.pixels), (2, [15, 57].as_slice()));
    }

    #[test]
    fn a_freed_image_can_come_back_under_its_key() {
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        let (sender, receiver) = vellium_types::render::resource_channel();
        let key = ResourceKey::Image(ImageKey(5));
        let put = || ResourceUpdate::PutImage {
            key: ImageKey(5),
            bitmap: Bitmap {
                size: [8, 8],
                stride: 32,
                format: BitmapFormat::Rgba8SrgbPremultiplied,
                pixels: vec![70u8; 256].into(),
            },
        };
        let root = DocumentId::ROOT;
        let first = sender.send(put()).unwrap();
        gpu.drain_resources(&receiver).unwrap();
        // Before the renderer let go of it, and after that.
        for retires in [false, true] {
            let freed = sender.send(ResourceUpdate::Free { key }).unwrap();
            gpu.drain_resources(&receiver).unwrap();
            if retires {
                gpu.retire_resources(freed).unwrap();
            }
            assert!(gpu.resources.get(root, key, freed).is_err());
            let again = sender.send(put()).unwrap();
            gpu.drain_resources(&receiver).unwrap();
            assert!(gpu.resources.get(root, key, again).is_ok());
        }
        // What was taken from a page as it was does without it.
        assert!(gpu.resources.get_kept(root, key, first).unwrap().is_none());
    }

    #[test]
    fn many_images_leave_little_staging_memory() {
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        let (sender, receiver) = vellium_types::render::resource_channel();
        let side = 800;
        let pixels: Arc<[u8]> = vec![90u8; (side * side * 4) as usize].into();
        for key in 1..=30 {
            sender
                .send(ResourceUpdate::PutImage {
                    key: ImageKey(key),
                    bitmap: Bitmap {
                        size: [side, side],
                        stride: side * 4,
                        format: BitmapFormat::Rgba8SrgbPremultiplied,
                        pixels: pixels.clone(),
                    },
                })
                .unwrap();
        }
        gpu.drain_resources(&receiver).unwrap();
        gpu.device()
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let Some(report) = gpu.device().generate_allocator_report() else {
            return;
        };
        let staging: u64 = (report.allocations.iter())
            .filter(|allocation| allocation.name.contains("taging"))
            .map(|allocation| allocation.size)
            .sum();
        assert!(staging <= BELT_KEPT + BELT_CHUNK, "{staging} bytes");
    }

    #[test]
    fn canvas_fills_and_strokes_glyphs_from_a_published_font() {
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        let canvas = NodeId::new(1, 0).unwrap();
        let (sender, updates) = vellium_types::render::resource_channel();
        sender
            .send(ResourceUpdate::PutFont {
                id: FontInstanceId(1),
                bytes: Arc::from(include_bytes!(
                    "../../../../tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.ttf"
                ).as_slice()),
                index: 0,
                size_bits: 36.0f32.to_bits(),
                coords: Arc::new([]),
            })
            .unwrap();
        let render = |gpu: &mut StaticRenderer, mode| {
            sender
                .send(ResourceUpdate::ResizeCanvas {
                    id: canvas,
                    size: [40, 40],
                })
                .unwrap();
            let prefix = sender
                .send(ResourceUpdate::SubmitCanvas {
                    id: canvas,
                    stream: shaped_draw(mode),
                })
                .unwrap();
            assert_eq!(gpu.drain_resources(&updates).unwrap(), prefix);
            gpu.read_canvas(canvas, prefix, None).unwrap().rgba
        };
        let fill = render(&mut gpu, 0);
        let stroke = render(&mut gpu, 1);
        let interior = |pixels: &[u8]| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] == 255)
                .count()
        };
        let edges = |pixels: &[u8]| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| (1..255).contains(&p[3]))
                .count()
        };
        assert!(edges(&fill) > 20 && edges(&stroke) > 20);
        assert!(interior(&fill) > interior(&stroke) + 20);
    }
    fn canvas_command(op: u8, payload: Vec<u8>) -> Arc<[u8]> {
        let mut stream = Vec::from(b"JCV1");
        let padded = payload.len().next_multiple_of(8);
        stream.extend((20 + padded as u32).to_le_bytes());
        stream.extend(1u32.to_le_bytes());
        stream.extend([op, 0, 0, 0]);
        stream.extend((payload.len() as u32).to_le_bytes());
        stream.extend(payload);
        stream.resize(20 + padded, 0);
        stream.into()
    }

    #[test]
    fn spilled_versions_preserve_pixels_for_readback_sampling_and_incremental_draws() {
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        gpu.resources.canvas_budget = 12;
        let (sender, updates) = vellium_types::render::resource_channel();
        let source = NodeId::from_raw(1);
        let copy = NodeId::from_raw(2);
        let pixel = |id, x, color: [u8; 4]| {
            let mut payload: Vec<_> = [x, 0, 1, 1u32]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            payload.extend(color);
            ResourceUpdate::SubmitCanvas {
                id,
                stream: canvas_command(25, payload),
            }
        };
        for id in [source, copy] {
            sender
                .send(ResourceUpdate::ResizeCanvas { id, size: [2, 1] })
                .unwrap();
        }
        gpu.drain_resources(&updates).unwrap();
        assert_eq!(gpu.resources.canvas_bytes, 0);
        let red = [240, 20, 30, 255];
        let blue = [10, 20, 250, 255];
        let first = sender.send(pixel(source, 0, red)).unwrap();
        sender.send(pixel(copy, 1, blue)).unwrap();
        gpu.drain_resources(&updates).unwrap();
        assert_eq!(gpu.resources.canvas_bytes, 8);
        assert!(matches!(
            gpu.resources.canvas(DocumentId::ROOT, source, first),
            Some(CanvasBitmap::Spilled(_))
        ));
        let full = [0., 0., 2., 1.];
        let mut payload = 1u32.to_le_bytes().to_vec();
        payload.extend(source.raw().to_le_bytes());
        payload.extend(full.into_iter().chain(full).flat_map(f64::to_le_bytes));
        let copied = sender
            .send(ResourceUpdate::SubmitCanvas {
                id: copy,
                stream: canvas_command(23, payload),
            })
            .unwrap();
        let updated = sender.send(pixel(source, 1, blue)).unwrap();
        gpu.drain_resources(&updates).unwrap();
        let expected = [red, blue].concat();
        assert_eq!(gpu.read_canvas(copy, copied, None).unwrap().rgba, expected);
        assert_eq!(
            gpu.read_canvas(source, updated, None).unwrap().rgba,
            expected
        );
        assert_eq!(
            gpu.read_canvas(source, first, Some(([-1, 0], [2, 1])))
                .unwrap()
                .rgba,
            [[0; 4], red].concat()
        );
        let restored = gpu
            .resources
            .canvas_placement(gpu.device(), gpu.queue(), DocumentId::ROOT, copy, copied)
            .unwrap();
        assert_eq!(
            crate::readback_rgba(gpu.device(), gpu.queue(), &restored.texture).unwrap(),
            expected
        );
        sender
            .send(ResourceUpdate::Free {
                key: ResourceKey::Canvas(source),
            })
            .unwrap();
        let last = sender
            .send(ResourceUpdate::Free {
                key: ResourceKey::Canvas(copy),
            })
            .unwrap();
        gpu.drain_resources(&updates).unwrap();
        gpu.retire_resources(last).unwrap();
        assert_eq!(gpu.resources.canvas_bytes, 0);
        assert!(gpu.resources.canvases.is_empty());
    }
}
