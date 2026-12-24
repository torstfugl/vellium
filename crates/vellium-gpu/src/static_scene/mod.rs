// SPDX-License-Identifier: MIT

mod atlas;
mod background;
mod color;
mod debug;
mod depth;
mod effects;
mod instances;
mod layers;
mod overdraw;
mod paths;
mod resources;
mod small_paths;
mod targets;
mod tiles;

use std::{
    collections::HashSet,
    fmt,
    sync::mpsc,
    time::{Duration, Instant},
};

use vellium_paint::{
    CommittedFrame, DRAG_IMAGE_ALPHA, DragOverlay, EffectId, EffectNode, world_transforms,
};
use vellium_types::{
    NodeId,
    fragment::{BlendMode, FragmentId},
    render::{DebugOverlays, FrameId, ResourceMessage, ResourceSeq, Viewport},
};
use wgpu::util::DeviceExt;

use self::{
    effects::{Effects, Params},
    instances::{Batch, Prepared, RasterTransform},
    layers::{Layer, Round, Step},
    paths::Paths,
    resources::Resources,
    targets::{Target, Targets},
    tiles::{PixelRect, TEXTURE_BUDGET, TileCache, Update, intersection, union},
};
use crate::{
    AdapterPreference, BackendKind, Error, FailureStage, GpuSelectionConfig, GraphicsError,
    SCENE_FORMAT, connect, readback_region, readback_rgba, select_headless_renderer,
    validate_extent,
};

/// GPU renderer for a committed static document and its ordered resources.
pub struct StaticRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_info: wgpu::AdapterInfo,
    supports_view_formats: bool,
    raster: Raster,
    effects: Effects,
    resources: Resources,
    placeholder: wgpu::TextureView,
    canvas: vellium_canvas::Renderer,
    small_paths: small_paths::SmallPaths,
    warned_3d: HashSet<FragmentId>,
    targets: Targets,
    tiles: Option<TileCache>,
    tile_stats: TileStats,
    drag_cache: Option<CachedDragImage>,
    /// The tiles the last cached render re-rastered or shifted.
    debug_tiles: Vec<(PixelRect, debug::TileMark)>,
    /// Built on first use by the overdraw overlay and dropped when it is off.
    overdraw: Option<overdraw::Overdraw>,
    atlas_view: Option<atlas::AtlasView>,
    in_flight: Option<wgpu::SubmissionIndex>,
}

struct CachedDragImage {
    id: u64,
    scale_bits: u64,
    size: [u32; 2],
    target: Target,
}

pub use tiles::TileStats;

/// How much memory [`StaticRenderer::trim`] gives back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trim {
    /// The scroll textures, the drag image, the effect layers and the icons,
    /// made again by the next frame that needs them.
    Tiles,
    /// Vello with the buffers it pools, which the next large path or canvas
    /// draw builds again (a pipeline compile, so a hitch).
    Vello,
}

/// A tightly packed top-down snapshot of the canvas's straight RGBA8 bitmap.
#[derive(Debug)]
pub struct CanvasPixels {
    pub size: [u32; 2],
    pub rgba: Vec<u8>,
}

impl fmt::Debug for StaticRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaticRenderer")
            .field("adapter", &self.adapter_info.name)
            .field("resource_watermark", &self.resources.watermark())
            .finish_non_exhaustive()
    }
}

impl StaticRenderer {
    pub async fn headless() -> Result<Self, Error> {
        Self::headless_on(AdapterPreference::Auto).await
    }

    pub async fn headless_on(preference: AdapterPreference) -> Result<Self, Error> {
        let config = crate::resolve_selection_config(preference)?;
        Self::headless_with(config).await.map_err(Into::into)
    }

    pub async fn headless_with(config: GpuSelectionConfig) -> Result<Self, GraphicsError> {
        select_headless_renderer(config).await
    }

    /// Use an adapter selected for the eventual surface, or the headless adapter.
    pub async fn new(adapter: &wgpu::Adapter) -> Result<Self, Error> {
        let device_start = crate::StartupSpan::new("device");
        let (device, queue) = connect(adapter).await?;
        drop(device_start);
        Ok(Self::with_device(adapter, device, queue))
    }

    pub(crate) fn with_validated_device(
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        validate_vello: bool,
    ) -> Result<Self, (FailureStage, String)> {
        let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let int_scope = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let mut renderer = Self::with_device(adapter, device.clone(), queue);
        if validate_vello {
            let _vello_span = crate::StartupSpan::new("vello-validate");
            match vello::Renderer::new(&device, vellium_canvas::vello_options(&device)) {
                Ok(vello) => renderer.canvas.install_vello(vello),
                Err(error) => {
                    let _ = pollster::block_on(int_scope.pop());
                    let _ = pollster::block_on(val_scope.pop());
                    return Err((
                        FailureStage::Pipeline,
                        format!("Vello renderer initialization failed: {error}"),
                    ));
                }
            }
        }
        if let Some(error) = pollster::block_on(int_scope.pop()) {
            let _ = pollster::block_on(val_scope.pop());
            return Err((
                FailureStage::Pipeline,
                format!("GPU internal error: {error}"),
            ));
        }
        if let Some(error) = pollster::block_on(val_scope.pop()) {
            return Err((
                FailureStage::Pipeline,
                format!("GPU validation error: {error}"),
            ));
        }
        Ok(renderer)
    }

    pub(crate) fn with_device(
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Self {
        let placeholder =
            resources::texture(&device, [1, 1], SCENE_FORMAT).create_view(&Default::default());
        let pipelines = crate::StartupSpan::new("static-pipelines");
        let raster = Raster::new(&device);
        let effects = Effects::new(&device);
        drop(pipelines);
        let _atlas = crate::StartupSpan::new("atlas-init");
        let supports_view_formats = crate::adapter_supports_view_formats(adapter);
        let canvas = vellium_canvas::Renderer::lazy(&device, &queue);
        Self {
            raster,
            effects,
            resources: Resources::new(&device),
            device,
            queue,
            adapter_info: adapter.get_info(),
            supports_view_formats,
            placeholder,
            canvas,
            small_paths: Default::default(),
            warned_3d: HashSet::new(),
            targets: Targets::default(),
            tiles: None,
            tile_stats: TileStats::default(),
            drag_cache: None,
            debug_tiles: Vec::new(),
            overdraw: None,
            atlas_view: None,
            in_flight: None,
        }
    }

    /// Give memory back while the window shows nothing new. Nothing visible
    /// or retained by the document is lost: bitmaps, atlases and canvas
    /// textures stay, and the next frame redraws what was dropped.
    pub fn trim(&mut self, level: Trim) {
        let before = crate::startup::enabled().then(|| self.allocated_bytes());
        match level {
            Trim::Tiles => {
                // The window presents the scene itself, so dropping it here
                // would free nothing and cost the next key press a full redraw.
                if let Some(cache) = &mut self.tiles {
                    cache.trim();
                }
                self.drag_cache = None;
                self.targets = Targets::default();
                self.small_paths = Default::default();
            }
            Trim::Vello => self.release_vello(),
        }
        // wgpu keeps a dropped resource until it sees the submissions that
        // used it finish, on a later submit or poll, and an idle window makes
        // neither. A failed wait only leaves the memory for that later work.
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(self.submission_timeout()),
        });
        if let Some(before) = before {
            eprintln!(
                "vellium-trim {level:?} allocator {:?} -> {:?}",
                before,
                self.allocated_bytes()
            );
        }
    }

    fn allocated_bytes(&self) -> Option<(u64, u64)> {
        self.device
            .generate_allocator_report()
            .map(|report| (report.total_allocated_bytes, report.total_reserved_bytes))
    }

    /// Build the Vello renderer now rather than at the first path or canvas.
    pub fn build_vello(&mut self) -> Result<(), Error> {
        self.canvas.vello_mut()?;
        Ok(())
    }

    /// Whether the window's Vello renderer, with the working buffers it pools,
    /// currently exists.
    pub fn has_vello(&self) -> bool {
        self.vello_used().is_some()
    }

    /// When Vello was last needed, or `None` while there is none.
    pub fn vello_used(&self) -> Option<Instant> {
        self.canvas.vello_used()
    }

    /// Drop the window's Vello renderer and its buffers. The next vector path
    /// or canvas draw builds a new one; resource bitmaps are untouched.
    pub fn release_vello(&mut self) {
        self.canvas.release_vello();
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_info.name
    }

    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }

    pub fn backend(&self) -> Option<BackendKind> {
        BackendKind::from_wgpu(self.adapter_info.backend)
    }

    /// Maximum wait for a GPU submission on the selected adapter.
    pub fn submission_timeout(&self) -> Duration {
        crate::submission_timeout(self.adapter_info.device_type)
    }

    /// Live RGBA canvas backing textures, excluding host copies and temporary render targets.
    pub fn canvas_texture_bytes(&self) -> u64 {
        self.resources.canvas_bytes
    }

    pub fn applied_resources(&self) -> ResourceSeq {
        self.resources.watermark()
    }

    /// Upload the available ordered queue prefix independently of frame delivery.
    pub fn drain_resources(
        &mut self,
        receiver: &mpsc::Receiver<ResourceMessage>,
    ) -> Result<ResourceSeq, Error> {
        self.resources.drain(
            &self.device,
            &self.queue,
            &self.effects,
            &mut self.canvas,
            receiver,
        )
    }

    pub fn apply_resources(
        &mut self,
        messages: impl IntoIterator<Item = ResourceMessage>,
    ) -> Result<ResourceSeq, Error> {
        self.resources.apply(
            &self.device,
            &self.queue,
            &self.effects,
            &mut self.canvas,
            messages,
            false,
        )
    }

    /// Apply a complete frame prefix. Adjacent writes to one canvas can
    /// share playback because no readback or frame needs an interior prefix.
    pub fn apply_frame_resources(
        &mut self,
        messages: impl IntoIterator<Item = ResourceMessage>,
    ) -> Result<ResourceSeq, Error> {
        self.resources.apply(
            &self.device,
            &self.queue,
            &self.effects,
            &mut self.canvas,
            messages,
            true,
        )
    }

    /// Canvas contexts lost since the last delivery to this window.
    pub fn take_lost_canvases(&mut self) -> Vec<vellium_types::DocumentNode> {
        self.resources.lost_canvases.take().into_iter().collect()
    }

    /// Read a canvas at an already applied resource prefix. A rectangle may
    /// extend outside the bitmap, where its pixels are transparent black.
    pub fn read_canvas(
        &self,
        id: NodeId,
        prefix: ResourceSeq,
        region: Option<([i32; 2], [u32; 2])>,
    ) -> Result<CanvasPixels, Error> {
        self.read_document_canvas(vellium_types::DocumentId::ROOT, id, prefix, region)
    }

    pub fn read_document_canvas(
        &self,
        document: vellium_types::DocumentId,
        id: NodeId,
        prefix: ResourceSeq,
        region: Option<([i32; 2], [u32; 2])>,
    ) -> Result<CanvasPixels, Error> {
        self.resources.verify_prefix(prefix)?;
        use vellium_canvas::Bitmap;
        let bitmap = self.resources.canvas(document, id, prefix);
        let bounds = bitmap.map_or([0, 0], Bitmap::size);
        let (origin, size) = region.unwrap_or(([0, 0], bounds));
        let clipped = [0, 1].map(|axis| {
            let start = i64::from(origin[axis]);
            let end = start + i64::from(size[axis]);
            let low = start.max(0);
            let high = end.min(i64::from(bounds[axis]));
            (low as u32, (high - low).max(0) as u32)
        });
        let [(x, width), (y, height)] = clipped;
        let mut rgba = match bitmap.filter(|_| width != 0 && height != 0) {
            Some(Bitmap::Resident(texture)) => {
                readback_region(&self.device, &self.queue, texture, [x, y], [width, height])?
            }
            Some(Bitmap::Spilled(image)) => {
                let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
                for row in y..y + height {
                    let start = (row as usize * bounds[0] as usize + x as usize) * 4;
                    pixels.extend_from_slice(&image.data.data()[start..start + width as usize * 4]);
                }
                pixels
            }
            Some(Bitmap::Blank(_)) => vec![0; width as usize * height as usize * 4],
            None => Vec::new(),
        };
        if [width, height] != size {
            let len = (size[0] as usize)
                .checked_mul(size[1] as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                .ok_or("canvas readback size overflow")?;
            let mut padded = Vec::new();
            padded.try_reserve_exact(len)?;
            padded.resize(len, 0);
            if !rgba.is_empty() {
                let left = (i64::from(x) - i64::from(origin[0])) as usize;
                let top = (i64::from(y) - i64::from(origin[1])) as usize;
                let stride = size[0] as usize * 4;
                for (row, source) in rgba.chunks_exact(width as usize * 4).enumerate() {
                    let offset = (top + row) * stride + left * 4;
                    padded[offset..offset + source.len()].copy_from_slice(source);
                }
            }
            rgba = padded;
        }
        Ok(CanvasPixels { size, rgba })
    }

    /// Drop resources freed by the oldest prefix that can still be presented.
    /// The caller supplies that prefix after retiring earlier frame references.
    pub fn retire_resources(&mut self, oldest_frame: ResourceSeq) -> Result<(), Error> {
        self.resources
            .retire_before(&self.device, oldest_frame, self.in_flight.as_ref())
    }

    /// Render into an sRGB-encoded, premultiplied RGBA8 target, which the next
    /// render may draw over.
    pub fn render(&mut self, frame: &CommittedFrame) -> Result<wgpu::Texture, Error> {
        let overlay = self.prepare_drag_overlay(frame)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let target = self.targets.scene(
            &self.device,
            frame.viewport.device,
            self.supports_view_formats,
        );
        self.draw_scene(frame, &target, &mut encoder)?;
        if let Some((drag_target, origin, area)) = overlay {
            self.composite_drag_overlay(&mut encoder, &target, &drag_target, origin, area);
        }
        self.draw_debug_overlays(&mut encoder, &target, frame)?;
        self.submit_frame(encoder)?;
        Ok(target.texture)
    }

    /// Draws the whole scene with its effects, without the overlays.
    fn draw_scene(
        &mut self,
        frame: &CommittedFrame,
        target: &Target,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), Error> {
        let size = frame.viewport.device;
        let [width, height] = size;
        let scale = frame.viewport.scale as f32;
        let data = self.prepare(frame, whole_window(frame))?;
        let background = wgpu::LoadOp::Clear(wgpu::Color::WHITE);
        if data.instances.is_empty() {
            drop(target.pass(encoder, background));
        } else {
            let raster = self
                .raster
                .bind(&self.device, &data, [width, height], scale)?;
            let mut passes = Passes {
                device: &self.device,
                encoder,
                raster,
                effects: &self.effects,
                targets: &self.targets,
                nodes: &frame.frame.property_trees.effects,
                data: &data,
                areas: &[whole_window(frame)],
                size,
                scale,
            };
            passes.group(EffectId(0), target, &data.batches, background);
        }
        Ok(())
    }

    /// Draws the developer overlays over `target`, which the caller then
    /// presents. Nothing is created when none is on.
    fn draw_debug_overlays(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        frame: &CommittedFrame,
    ) -> Result<(), Error> {
        // The tile marks belong to one frame.
        let tiles = std::mem::take(&mut self.debug_tiles);
        let atlas_on = frame
            .debug
            .as_deref()
            .is_some_and(|view| view.mask.contains(DebugOverlays::ATLAS));
        let pages = if atlas_on {
            self.resources.atlas_pages()
        } else {
            self.atlas_view = None;
            Vec::new()
        };
        let panels = atlas::layout(&pages, frame.viewport.device, frame.viewport.scale as f32);
        let lists = debug::lists(frame, &tiles, &panels);
        let overdraw = frame
            .debug
            .as_deref()
            .is_some_and(|view| view.mask.contains(DebugOverlays::OVERDRAW));
        if !overdraw {
            self.overdraw = None;
        }
        if lists.is_empty() && !overdraw && panels.is_empty() {
            return Ok(());
        }
        let size = frame.viewport.device;
        let scale = frame.viewport.scale as f32;
        if !panels.is_empty() {
            let view = self
                .atlas_view
                .get_or_insert_with(|| atlas::AtlasView::new(&self.device));
            let thumbnails = self.targets.layer(&self.device, size);
            drop(thumbnails.pass(encoder, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)));
            view.draw(&self.device, encoder, &thumbnails, size, &pages, &panels);
            self.effects.draw_in(
                &self.device,
                encoder,
                target,
                [&thumbnails.view, &self.placeholder, &self.placeholder],
                Params::overlay(1.0, [0, 0]),
                true,
                None,
            );
        }
        if overdraw {
            let data = self.prepare(frame, whole_window(frame))?;
            if !data.instances.is_empty() {
                let overdraw = self
                    .overdraw
                    .get_or_insert_with(|| overdraw::Overdraw::new(&self.device, &self.raster));
                let raster = self.raster.bind(&self.device, &data, size, scale)?;
                let heat = overdraw.heat_map(&self.device, encoder, &raster, &data.batches, size);
                self.effects.draw_in(
                    &self.device,
                    encoder,
                    target,
                    [&heat.view, &self.placeholder, &self.placeholder],
                    Params::overlay(1.0, [0, 0]),
                    true,
                    None,
                );
            }
        }
        for list in &lists {
            let overlay = self.targets.layer(&self.device, size);
            drop(overlay.pass(encoder, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)));
            let data = self.prepare(list, whole_window(list))?;
            if !data.instances.is_empty() {
                let raster = self.raster.bind(&self.device, &data, size, scale)?;
                let mut passes = Passes {
                    device: &self.device,
                    encoder,
                    raster,
                    effects: &self.effects,
                    targets: &self.targets,
                    nodes: &list.frame.property_trees.effects,
                    data: &data,
                    areas: &[whole_window(list)],
                    size,
                    scale,
                };
                passes.group(EffectId(0), &overlay, &data.batches, wgpu::LoadOp::Load);
            }
            self.effects.draw_in(
                &self.device,
                encoder,
                target,
                [&overlay.view, &self.placeholder, &self.placeholder],
                Params::overlay(1.0, [0, 0]),
                true,
                None,
            );
        }
        Ok(())
    }

    fn prepare_drag_overlay(
        &mut self,
        frame: &CommittedFrame,
    ) -> Result<Option<(Target, [i32; 2], PixelRect)>, Error> {
        let Some(overlay) = &frame.drag_overlay else {
            self.drag_cache = None;
            return Ok(None);
        };
        let scale = frame.viewport.scale;
        let Some((target, drag_size)) = self.drag_image_target(overlay, scale)? else {
            return Ok(None);
        };
        let origin_css = overlay.origin();
        let origin = [
            (f64::from(origin_css.x) * scale).round() as i32,
            (f64::from(origin_css.y) * scale).round() as i32,
        ];
        let [vw, vh] = frame.viewport.device;
        let x0 = origin[0].clamp(0, vw as i32);
        let y0 = origin[1].clamp(0, vh as i32);
        let x1 = origin[0]
            .saturating_add(drag_size[0] as i32)
            .clamp(0, vw as i32);
        let y1 = origin[1]
            .saturating_add(drag_size[1] as i32)
            .clamp(0, vh as i32);
        if x1 <= x0 || y1 <= y0 {
            return Ok(None);
        }
        let area = [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32];
        Ok(Some((target, origin, area)))
    }

    fn drag_image_target(
        &mut self,
        overlay: &DragOverlay,
        scale: f64,
    ) -> Result<Option<(Target, [u32; 2])>, Error> {
        let width = (f64::from(overlay.image.size.width) * scale).ceil() as u32;
        let height = (f64::from(overlay.image.size.height) * scale).ceil() as u32;
        if width == 0 || height == 0 {
            return Ok(None);
        }
        let max = self.device.limits().max_texture_dimension_2d;
        let size = [width.min(max), height.min(max)];
        let scale_bits = scale.to_bits();
        if let Some(cached) = &self.drag_cache
            && cached.id == overlay.image.id
            && cached.scale_bits == scale_bits
            && cached.size == size
        {
            return Ok(Some((cached.target.clone(), cached.size)));
        }
        let drag_frame = CommittedFrame {
            id: FrameId(0),
            viewport: Viewport {
                css: overlay.image.size,
                device: size,
                scale,
                epoch: 0,
            },
            frame: overlay.image.frame.clone(),
            publication: None,
            drag_overlay: None,
            debug: None,
        };
        let data = self.prepare(&drag_frame, whole_window(&drag_frame))?;
        let target = Target::new(&self.device, size);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        drop(target.pass(&mut encoder, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)));
        if !data.instances.is_empty() {
            let raster = self.raster.bind(&self.device, &data, size, scale as f32)?;
            let mut passes = Passes {
                device: &self.device,
                encoder: &mut encoder,
                raster,
                effects: &self.effects,
                targets: &self.targets,
                nodes: &drag_frame.frame.property_trees.effects,
                data: &data,
                areas: &[whole_window(&drag_frame)],
                size,
                scale: scale as f32,
            };
            passes.group(EffectId(0), &target, &data.batches, wgpu::LoadOp::Load);
        }
        self.submit_frame(encoder)?;
        self.drag_cache = Some(CachedDragImage {
            id: overlay.image.id,
            scale_bits,
            size,
            target: target.clone(),
        });
        Ok(Some((target, size)))
    }

    fn composite_drag_overlay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        drag_target: &Target,
        origin: [i32; 2],
        area: PixelRect,
    ) {
        self.effects.draw_in(
            &self.device,
            encoder,
            target,
            [&drag_target.view, &self.placeholder, &self.placeholder],
            Params::overlay(DRAG_IMAGE_ALPHA, origin),
            true,
            Some(area),
        );
    }

    /// Submit a frame once the previous frame's GPU work has finished, so at
    /// most one frame waits behind the one being encoded. Without this limit
    /// an adapter slower than the host's frame loop (WARP runs on the CPU)
    /// queues frame after frame, each holding its effect targets, until the
    /// device runs out of memory. If the wait fails, the previous frame stays
    /// in flight, so the next frame waits for it again.
    fn submit_frame(&mut self, encoder: wgpu::CommandEncoder) -> Result<(), Error> {
        if let Some(previous) = &self.in_flight {
            self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(previous.clone()),
                timeout: Some(self.submission_timeout()),
            })?;
        }
        self.in_flight = Some(self.queue.submit([encoder.finish()]));
        self.targets.end_frame();
        Ok(())
    }

    fn validate_frame(&self, frame: &CommittedFrame) -> Result<(), Error> {
        let size = frame.viewport.device;
        let scale = frame.viewport.scale;
        validate_extent(&self.device, size)?;
        if !(scale as f32).is_finite() || (scale as f32) <= 0.0 {
            return Err("invalid device pixel ratio".into());
        }
        self.resources.verify_prefix(frame.frame.resource_updates)
    }

    pub fn tile_stats(&self) -> TileStats {
        self.tile_stats
    }

    /// Update the retained scene. What changed is found by 512-pixel tiles, and
    /// drawn over the last frame in one pass. Pixels that a scroll moves go
    /// through the tiles' textures. Filters, backdrops and blend modes sample
    /// past the changed area, so a changed frame that shows one draws the whole
    /// scene.
    pub fn render_cached(&mut self, frame: &CommittedFrame) -> Result<wgpu::Texture, Error> {
        let viewport = frame.viewport;
        self.validate_frame(frame)?;
        let [width, height] = viewport.device.map(u64::from);
        let cache_bytes = width * height * 8;
        if cache_bytes > TEXTURE_BUDGET.saturating_sub(self.resources.texture_bytes()) {
            self.tiles = None;
            self.tile_stats = TileStats::default();
            return self.render(frame);
        }
        let mut cache = self
            .tiles
            .take()
            .filter(|cache| cache.viewport == viewport)
            .unwrap_or_else(|| TileCache::new(&self.device, viewport, self.supports_view_formats));
        let mut updates = cache.updates(frame, self.resources.changed());
        let changed = updates.iter().any(|update| *update != Update::Keep);
        let spreads = changed && vellium_paint::shows_spreading_effects(&frame.frame, viewport);
        // A scroll can move an effect's items without its clip.
        let shifts = updates
            .iter()
            .any(|update| matches!(update, Update::Shift { .. }));
        if changed
            && (spreads
                || cache.spreads
                || (shifts && vellium_paint::shows_effects(&frame.frame, viewport)))
        {
            for (update, tile) in updates.iter_mut().zip(&cache.tiles) {
                *update = Update::Rasterize(tile.area);
            }
        }
        if changed {
            cache.spreads = spreads;
        }
        self.debug_tiles = if frame
            .debug
            .as_deref()
            .is_some_and(|view| view.mask.contains(DebugOverlays::TILES))
        {
            cache
                .tiles
                .iter()
                .zip(&updates)
                .filter_map(|(tile, update)| match update {
                    Update::Keep => None,
                    Update::Rasterize(_) => Some((tile.area, debug::TileMark::Rasterized)),
                    Update::Shift { .. } => Some((tile.area, debug::TileMark::Shifted)),
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut stats = TileStats {
            rasterized: updates
                .iter()
                .filter(|update| matches!(update, Update::Rasterize(_)))
                .count(),
            ..TileStats::default()
        };
        // Without pixels to keep, one pass over the scene does it.
        let whole =
            |(tile, update): (&tiles::Tile, &Update)| *update == Update::Rasterize(tile.area);
        if changed && cache.tiles.iter().zip(&updates).all(whole) {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.draw_scene(frame, &cache.scene, &mut encoder)?;
            self.submit_frame(encoder)?;
        } else if changed {
            let mut areas = Vec::new();
            let mut encoder = self.device.create_command_encoder(&Default::default());
            // Copies from the old scene complete before anything is put back
            // into it, including when the scroll shift overlaps.
            for (tile, update) in cache.tiles.iter_mut().zip(&updates) {
                match *update {
                    Update::Keep => stats.reused += 1,
                    Update::Rasterize(area) => areas.push(area),
                    Update::Shift {
                        source,
                        destination,
                    } => {
                        stats.shifted += 1;
                        let to = tile.within(destination);
                        let target = tile.target(&self.device);
                        tiles::copy(&mut encoder, &cache.scene, source, target, to);
                    }
                }
            }
            for (tile, update) in cache.tiles.iter_mut().zip(&updates) {
                if let Update::Shift { destination, .. } = *update {
                    let [x, y, ..] = tile.within(destination);
                    tiles::copy(
                        &mut encoder,
                        tile.target(&self.device),
                        [x, y],
                        &cache.scene,
                        destination,
                    );
                }
            }
            if let Some(all) = areas.iter().copied().reduce(tiles::union) {
                let mut data = self.prepare(frame, all)?;
                data.start_white(viewport);
                let raster = self.raster.bind(
                    &self.device,
                    &data,
                    viewport.device,
                    viewport.scale as f32,
                )?;
                let mut passes = Passes {
                    device: &self.device,
                    encoder: &mut encoder,
                    raster,
                    effects: &self.effects,
                    targets: &self.targets,
                    nodes: &frame.frame.property_trees.effects,
                    data: &data,
                    areas: &tiles::joined(areas),
                    size: viewport.device,
                    scale: viewport.scale as f32,
                };
                passes.group(EffectId(0), &cache.scene, &data.batches, wgpu::LoadOp::Load);
            }
            self.submit_frame(encoder)?;
        } else {
            stats.reused = updates.len();
        }
        cache.previous = Some(frame.clone());
        let cached_scene = cache.scene.clone();
        self.tile_stats = stats;
        self.tiles = Some(cache);
        let drag = self.prepare_drag_overlay(frame)?;
        let debug = frame
            .frame
            .overlay_items
            .as_ref()
            .is_some_and(|items| !items.is_empty())
            || frame.debug.is_some();
        if drag.is_none() && !debug {
            self.debug_tiles.clear();
            return Ok(cached_scene.texture);
        }
        // The retained scene stays free of overlay pixels: draw on a copy.
        let output = self
            .targets
            .scene(&self.device, viewport.device, self.supports_view_formats);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        tiles::copy(
            &mut encoder,
            &cached_scene,
            [0, 0],
            &output,
            [0, 0, viewport.device[0], viewport.device[1]],
        );
        if let Some((drag_target, origin, area)) = drag {
            self.composite_drag_overlay(&mut encoder, &output, &drag_target, origin, area);
        }
        self.draw_debug_overlays(&mut encoder, &output, frame)?;
        self.submit_frame(encoder)?;
        Ok(output.texture)
    }

    /// Get everything ready that draws into an area of the window.
    fn prepare(&mut self, frame: &CommittedFrame, area: PixelRect) -> Result<Prepared, Error> {
        self.validate_frame(frame)?;
        let matrices = world_transforms(&frame.frame.property_trees);
        let visible = vellium_paint::visible_items(&frame.frame, &matrices, frame.viewport, area);
        // The path atlas is kept from frame to frame, so it holds all in view.
        // A frame that draws none of them leaves it for the next.
        let paths = if paths::kept_out(&frame.frame, &visible) {
            Paths::none(&frame.frame, &self.placeholder)
        } else {
            Paths::prepare(
                &self.device,
                &self.queue,
                (&mut self.canvas, &mut self.small_paths),
                &self.placeholder,
                &frame.frame,
                frame.viewport,
                &matrices,
            )?
        };
        Prepared::new(
            &self.device,
            &self.queue,
            &self.resources,
            (frame, &visible),
            (&paths, matrices),
            &self.placeholder,
            &mut self.warned_3d,
        )
    }

    /// Return top-down RGBA8 with straight alpha and no row padding.
    pub fn render_rgba(&mut self, frame: &CommittedFrame) -> Result<Vec<u8>, Error> {
        let scene = self.render(frame)?;
        self.read_scene_rgba(&scene)
    }

    pub fn render_cached_rgba(&mut self, frame: &CommittedFrame) -> Result<Vec<u8>, Error> {
        let scene = self.render_cached(frame)?;
        self.read_scene_rgba(&scene)
    }

    pub fn read_scene_rgba(&self, scene: &wgpu::Texture) -> Result<Vec<u8>, Error> {
        let mut pixels = readback_rgba(&self.device, &self.queue, scene)?;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            if alpha != 0 && alpha != 255 {
                for component in &mut pixel[..3] {
                    *component = ((u32::from(*component) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        Ok(pixels)
    }
}

fn whole_window(frame: &CommittedFrame) -> PixelRect {
    let [width, height] = frame.viewport.device;
    [0, 0, width, height]
}

pub(super) fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

#[derive(Debug)]
struct Raster {
    layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
}

impl Raster {
    fn shader(device: &wgpu::Device) -> wgpu::ShaderModule {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vellium static draw shader"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{}\n{}",
                    crate::TEXT_COVERAGE_WGSL,
                    include_str!("../../shaders/static.wgsl")
                )
                .into(),
            ),
        })
    }

    fn new(device: &wgpu::Device) -> Self {
        let buffer = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = wgpu::BufferBindingType::Storage { read_only: true };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vellium static draw bindings"),
            entries: &[
                buffer(
                    0,
                    wgpu::ShaderStages::VERTEX_FRAGMENT,
                    wgpu::BufferBindingType::Uniform,
                ),
                buffer(1, wgpu::ShaderStages::VERTEX_FRAGMENT, storage),
                buffer(2, wgpu::ShaderStages::FRAGMENT, storage),
                buffer(3, wgpu::ShaderStages::VERTEX_FRAGMENT, storage),
                texture_entry(4),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vellium static draw textures"),
            entries: &[texture_entry(0)],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vellium static draw layout"),
            bind_group_layouts: &[Some(&layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let shader = Self::shader(device);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vellium static primitive pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("draw"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("vellium atlas sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            layout,
            texture_layout,
            pipeline,
            sampler,
        }
    }

    fn bind<'a>(
        &'a self,
        device: &wgpu::Device,
        data: &Prepared,
        [width, height]: [u32; 2],
        scale: f32,
    ) -> Result<BoundRaster<'a>, Error> {
        let viewport = [width as f32 / scale, height as f32 / scale, scale, 0.0];
        let transforms: Vec<_> = data
            .matrices
            .iter()
            .copied()
            .map(RasterTransform::new)
            .collect();
        // One buffer for all of them: each one costs wgpu a staging buffer too.
        let limits = device.limits();
        let alignment = limits
            .min_storage_buffer_offset_alignment
            .max(limits.min_uniform_buffer_offset_alignment) as usize;
        let mut contents = Vec::new();
        let mut place = |label, bytes: &[u8]| {
            if bytes.len() as u64 > limits.max_storage_buffer_binding_size {
                return Err(format!("{label} exceeds the GPU storage binding limit"));
            }
            contents.resize(contents.len().next_multiple_of(alignment), 0);
            let offset = contents.len() as u64;
            contents.extend_from_slice(bytes);
            Ok((offset, wgpu::BufferSize::new(bytes.len() as u64)))
        };
        let viewport = place("vellium viewport", bytemuck::bytes_of(&viewport))?;
        let matrices = place("vellium transforms", bytemuck::cast_slice(&transforms))?;
        let clips = place("vellium clips", bytemuck::cast_slice(&data.clips))?;
        let instances = place("vellium instances", bytemuck::cast_slice(&data.instances))?;
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vellium draw data"),
            contents: &contents,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::STORAGE,
        });
        let bound = |binding, (offset, size)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset,
                size,
            }),
        };
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vellium static draw state"),
            layout: &self.layout,
            entries: &[
                bound(0, viewport),
                bound(1, matrices),
                bound(2, clips),
                bound(3, instances),
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&data.textures[1]),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let textures = data
            .textures
            .iter()
            .map(|view| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("vellium static draw texture"),
                    layout: &self.texture_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    }],
                })
            })
            .collect();
        Ok(BoundRaster {
            pipeline: &self.pipeline,
            bindings,
            textures,
        })
    }
}

struct BoundRaster<'a> {
    pipeline: &'a wgpu::RenderPipeline,
    bindings: wgpu::BindGroup,
    textures: Vec<wgpu::BindGroup>,
}

impl BoundRaster<'_> {
    /// Draw into a target that covers the window, and change only pixels in
    /// `area`.
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, batches: &[Batch], area: PixelRect) {
        self.draw_with(self.pipeline, pass, batches, area);
    }

    fn draw_with(
        &self,
        pipeline: &wgpu::RenderPipeline,
        pass: &mut wgpu::RenderPass<'_>,
        batches: &[Batch],
        area: PixelRect,
    ) {
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.bindings, &[]);
        for batch in batches {
            let Some([x, y, w, h]) = intersection(batch.scissor, area) else {
                continue;
            };
            pass.set_scissor_rect(x, y, w, h);
            pass.set_bind_group(1, &self.textures[batch.texture], &[]);
            pass.draw(0..4, batch.indices.clone());
        }
    }
}

/// The parts of an area that are in others.
fn parts(others: &[PixelRect], area: PixelRect) -> impl Iterator<Item = PixelRect> {
    others
        .iter()
        .filter_map(move |&other| intersection(area, other))
}

struct Passes<'a> {
    device: &'a wgpu::Device,
    encoder: &'a mut wgpu::CommandEncoder,
    raster: BoundRaster<'a>,
    effects: &'a Effects,
    targets: &'a Targets,
    nodes: &'a [EffectNode],
    data: &'a Prepared,
    /// The only pixels that may change, in areas that share none. They take
    /// in the whole window unless all groups are plain.
    areas: &'a [PixelRect],
    size: [u32; 2],
    scale: f32,
}

impl Passes<'_> {
    /// Draw a group into its target, which starts out as `load` says.
    fn group(
        &mut self,
        group: EffectId,
        target: &Target,
        mut batches: &[Batch],
        mut load: wgpu::LoadOp<wgpu::Color>,
    ) {
        let mut round = Round::default();
        while let Some(first) = batches.first() {
            let count;
            if first.effect == group {
                count = batches
                    .iter()
                    .take_while(|batch| batch.effect == group)
                    .count();
                round.steps.push(Step::Draw(&batches[..count]));
            } else {
                let child = self
                    .child_of(group, first.effect)
                    .expect("effect tree encloses its batches");
                count = batches
                    .iter()
                    .take_while(|batch| self.child_of(group, batch.effect) == Some(child))
                    .count();
                let child_batches = &batches[..count];
                if let Some(layer) = self.layer(child, child_batches) {
                    if !round.has_room(layer.area) {
                        self.round(target, std::mem::take(&mut round), &mut load);
                    }
                    if parts(self.areas, layer.area).next().is_some() {
                        round.composite(layer);
                    }
                } else {
                    self.round(target, std::mem::take(&mut round), &mut load);
                    self.start(target, &mut load);
                    self.isolated(child, target, child_batches);
                }
            }
            batches = &batches[count..];
        }
        self.round(target, round, &mut load);
        self.start(target, &mut load);
    }

    /// Clear a target that no pass has drawn to yet.
    fn start(&mut self, target: &Target, load: &mut wgpu::LoadOp<wgpu::Color>) {
        if !matches!(load, wgpu::LoadOp::Load) {
            drop(target.pass(self.encoder, std::mem::replace(load, wgpu::LoadOp::Load)));
        }
    }

    /// A group that can share a texture with others: it has nothing to it but
    /// opacity and a clip.
    fn layer<'b>(&self, id: EffectId, batches: &'b [Batch]) -> Option<Layer<'b>> {
        let effect = &self.nodes[id.0 as usize];
        (effect.is_plain() && batches.iter().all(|batch| batch.effect == id)).then(|| Layer {
            batches,
            area: self.painted_area(id, batches),
            opacity: effect.opacity,
            mask: self.data.masks[id.0 as usize].composite,
        })
    }

    fn round(&mut self, target: &Target, round: Round<'_>, load: &mut wgpu::LoadOp<wgpu::Color>) {
        if round.steps.is_empty() {
            return;
        }
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let mut composites = Vec::new();
        if !round.layers.is_empty() {
            let shared = self.targets.layer(self.device, self.size);
            let mut pass = shared.pass(self.encoder, clear);
            for layer in &round.layers {
                for area in parts(self.areas, layer.area) {
                    self.raster.draw(&mut pass, layer.batches, area);
                }
            }
            drop(pass);
            let masks: Vec<_> = round
                .layers
                .iter()
                .filter_map(|layer| Some((layer.mask?, layer.area)))
                .collect();
            let mask = (!masks.is_empty()).then(|| self.mask(&masks));
            composites.extend(round.layers.iter().map(|layer| {
                let mask = mask.as_ref().filter(|_| layer.mask.is_some());
                let mask_view = mask.map_or(&shared.view, |mask| &mask.view);
                self.effects.bind(
                    self.device,
                    [&shared.view, &shared.view, mask_view],
                    Params::opacity(layer.opacity).with_mask(mask.is_some()),
                )
            }));
        }
        let mut pass = target.pass(self.encoder, std::mem::replace(load, wgpu::LoadOp::Load));
        for step in &round.steps {
            match *step {
                Step::Draw(batches) => {
                    for &area in self.areas {
                        self.raster.draw(&mut pass, batches, area);
                    }
                }
                Step::Composite(index) => {
                    for area in parts(self.areas, round.layers[index].area) {
                        self.effects
                            .run(&mut pass, &composites[index], true, Some(area));
                    }
                }
            }
        }
    }

    fn child_of(&self, parent: EffectId, mut node: EffectId) -> Option<EffectId> {
        while node != parent && node != EffectId(0) {
            let ancestor = self.nodes[node.0 as usize].parent;
            if ancestor == parent {
                return Some(node);
            }
            node = ancestor;
        }
        None
    }

    /// Rasterize mask instances, each in its own area. The rest stays
    /// transparent, so callers sample a mask only inside its area.
    fn mask(&mut self, masks: &[(u32, PixelRect)]) -> Target {
        let mask = self.targets.layer(self.device, self.size);
        let [w, h] = self.size;
        let batches: Vec<_> = masks
            .iter()
            .map(|&(index, scissor)| Batch {
                indices: index..index + 1,
                effect: EffectId(0),
                texture: 0,
                scissor,
            })
            .collect();
        self.raster.draw(
            &mut mask.pass(self.encoder, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)),
            &batches,
            [0, 0, w, h],
        );
        mask
    }

    /// The device pixels of its parent that compositing isolated group `id`
    /// can change: the union of what its batches draw within. Outside
    /// it the group stays transparent, and premultiplied `over` with a
    /// transparent source leaves the parent exactly as it was. A filter on
    /// the group, or a filter, backdrop or non-normal blend on an effect
    /// nested inside it, can paint beyond that, so those groups use
    /// the whole viewport.
    fn painted_area(&self, id: EffectId, batches: &[Batch]) -> PixelRect {
        let full = [0, 0, self.size[0], self.size[1]];
        if !self.nodes[id.0 as usize].filters.is_empty() {
            return full;
        }
        let mut area: Option<PixelRect> = None;
        for batch in batches {
            let mut node = batch.effect;
            while node != id && node != EffectId(0) {
                let nested = &self.nodes[node.0 as usize];
                if !nested.is_plain() {
                    return full;
                }
                node = nested.parent;
            }
            if let Some(ink) = self.data.ink(batch, self.size, self.scale) {
                area = Some(area.map_or(ink, |area| union(area, ink)));
            }
        }
        area.unwrap_or([0, 0, 0, 0])
    }

    fn isolated(&mut self, id: EffectId, parent: &Target, batches: &[Batch]) {
        let effect = &self.nodes[id.0 as usize];
        let masks = self.data.masks[id.0 as usize];
        if let Some(index) = masks.backdrop {
            let original = parent.copy(self.device, self.encoder, self.targets, self.size);
            let filtered = self
                .effects
                .filter(
                    (self.device, self.targets),
                    self.encoder,
                    original.clone(),
                    self.size,
                    self.scale,
                    true,
                )
                .apply(&effect.backdrop);
            let mask = self.mask(&[(index, [0, 0, self.size[0], self.size[1]])]);
            self.effects.draw(
                self.device,
                self.encoder,
                parent,
                [&filtered.view, &original.view, &mask.view],
                Params::backdrop(effect.opacity),
                false,
            );
        }
        let group = self.targets.layer(self.device, self.size);
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        self.group(id, &group, batches, clear);
        let filtered = self
            .effects
            .filter(
                (self.device, self.targets),
                self.encoder,
                group,
                self.size,
                self.scale,
                false,
            )
            .apply(&effect.filters);
        let area = if effect.blend == BlendMode::Normal {
            self.painted_area(id, batches)
        } else {
            [0, 0, self.size[0], self.size[1]]
        };
        if area[2] == 0 || area[3] == 0 {
            return;
        }
        let mask = masks.composite.map(|index| self.mask(&[(index, area)]));
        let mask_view = mask.as_ref().map_or(&filtered.view, |mask| &mask.view);
        if effect.blend == BlendMode::Normal {
            let bind = self.effects.bind(
                self.device,
                [&filtered.view, &filtered.view, mask_view],
                Params::opacity(effect.opacity).with_mask(mask.is_some()),
            );
            let areas: Vec<_> = parts(self.areas, area).collect();
            let mut pass = parent.pass(self.encoder, wgpu::LoadOp::Load);
            for area in areas {
                self.effects.run(&mut pass, &bind, true, Some(area));
            }
        } else {
            let backdrop = parent.copy(self.device, self.encoder, self.targets, self.size);
            self.effects.draw(
                self.device,
                self.encoder,
                parent,
                [&filtered.view, &backdrop.view, mask_view],
                Params::blend(effect.blend, effect.opacity).with_mask(mask.is_some()),
                false,
            );
        }
    }
}
