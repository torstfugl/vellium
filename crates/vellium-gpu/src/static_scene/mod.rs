// SPDX-License-Identifier: MIT

mod atlas;
mod background;
mod color;
mod counts;
mod debug;
mod depth;
mod draw_data;
mod effects;
mod instances;
mod layers;
mod overdraw;
mod paths;
mod regions;
mod resources;
mod small_paths;
mod targets;
mod tiles;

use std::{
    collections::HashSet,
    fmt,
    ops::Range,
    sync::mpsc,
    time::{Duration, Instant},
};

use vellium_paint::{
    CommittedFrame, DRAG_IMAGE_ALPHA, DragOverlay, EffectId, EffectNode, Frame, Matrix,
    world_transforms,
};
use vellium_types::{
    NodeId,
    fragment::{BlendMode, FragmentId, MaskCompose},
    render::{DebugOverlays, FrameId, ResourceMessage, ResourceSeq, Viewport},
};
use wgpu::util::DeviceExt;

use self::{
    counts::{Counter, FrameCounts},
    draw_data::{DrawData, Groups, Parts},
    effects::{Compose, Effects, Params},
    instances::{Batch, Prepared, RasterTransform},
    layers::{Layer, Round, Step},
    paths::Paths,
    regions::{Regions, backdrop_sources, grown, parts},
    resources::Resources,
    targets::{Surface, Target, Targets},
    tiles::{Below, PixelRect, TEXTURE_BUDGET, TileCache, Update, intersection, union},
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
    draw_data: DrawData,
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
            draw_data: DrawData::default(),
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
                self.draw_data = DrawData::default();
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

    /// Build the shader of groups and filters now rather than at the first of them.
    pub fn build_effects(&self) {
        self.effects.build();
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

    /// Has this renderer take over from one whose device is lost, which had
    /// applied the resources up to `applied`.
    pub fn await_restart(&mut self, applied: ResourceSeq) {
        self.resources.await_restart(applied);
    }

    /// The first prefix whose frames this renderer has the resources of, or
    /// nothing while it waits for a [`ResourceUpdate::Restart`].
    ///
    /// [`ResourceUpdate::Restart`]: vellium_types::render::ResourceUpdate::Restart
    pub fn first_resources(&self) -> Option<ResourceSeq> {
        self.resources.start()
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
        let background = wgpu::LoadOp::Clear(wgpu::Color::WHITE);
        self.paint(
            frame,
            vec![whole_window(frame)],
            target,
            encoder,
            background,
            None,
        )
    }

    /// Draws some areas of a frame, which share no pixel. The target starts out
    /// as `load` says, and in a part of the window those areas start out white.
    /// With `kept` come the frame before this one and what is kept from it.
    fn paint(
        &mut self,
        frame: &CommittedFrame,
        areas: Vec<PixelRect>,
        target: &Target,
        encoder: &mut wgpu::CommandEncoder,
        load: wgpu::LoadOp<wgpu::Color>,
        kept: Option<(&Frame, &mut Option<Below>)>,
    ) -> Result<(), Error> {
        let viewport = frame.viewport;
        let partial = areas != [whole_window(frame)];
        let matrices = world_transforms(&frame.frame.property_trees);
        let mut regions = Regions::new(frame, &matrices, areas.clone(), None);
        let mut below = None;
        if let Some((previous, kept)) = kept {
            let cover = regions
                .cover
                .filter(|&id| vellium_paint::same_below(previous, &frame.frame, id));
            if kept.as_ref().map(|kept| kept.id) != cover {
                *kept = None;
            }
            if let Some(id) = cover {
                let at = id.0 as usize;
                let needed = &regions.outside[at];
                let backdrop = regions.backdrops[at].into_iter();
                let shows = backdrop.flat_map(|area| parts(needed, area)).next();
                let kept = kept.get_or_insert_with(|| Below {
                    id,
                    surface: Surface {
                        target: Target::new(&self.device, viewport.device),
                        area: whole_window(frame),
                    },
                    areas: Vec::new(),
                });
                if shows.is_some() {
                    let ready = kept.has(needed);
                    if ready {
                        regions = Regions::new(frame, &matrices, areas.clone(), Some(id));
                    }
                    below = Some((kept, ready));
                }
            }
        }
        let mut data = self.prepare(frame, matrices, &regions)?;
        let nodes = &*frame.frame.property_trees.effects;
        let below = below.and_then(|(kept, ready)| {
            // An opaque box over the areas leaves out the filter and all under it.
            let id = Some(kept.id);
            let mut batches = data.batches.iter();
            if !batches.any(|batch| child_of(nodes, EffectId(0), batch.effect) == id) {
                return None;
            }
            if !ready {
                kept.add(&regions.outside[kept.id.0 as usize]);
            }
            Some((&*kept, ready))
        });
        if partial {
            data.start_white(viewport);
        }
        if data.instances.is_empty() {
            drop(target.pass(encoder, load));
            return Ok(());
        }
        let scale = viewport.scale as f32;
        let gpu = (&self.device, &self.queue);
        let raster = self
            .raster
            .bind(gpu, &self.draw_data, &data, viewport.device, scale)?;
        // What a backdrop filter needs around the areas can have something else
        // over it in the target, so it is drawn on the side.
        let window = whole_window(frame);
        let scene = Surface {
            target: target.clone(),
            area: window,
        };
        let around = regions.inside[0].iter().copied().reduce(union);
        let beside = around
            .filter(|_| regions.inside[0] != areas)
            .map(|area| self.targets.part(&self.device, area, viewport.device));
        let mut passes = Passes {
            device: &self.device,
            encoder,
            raster,
            effects: &self.effects,
            targets: &self.targets,
            nodes: &frame.frame.property_trees.effects,
            data: &data,
            regions: &regions,
            below,
            size: viewport.device,
            scale,
        };
        let drawn = beside.as_ref().unwrap_or(&scene);
        passes.group(EffectId(0), drawn, window, &data.batches, load);
        if let Some(beside) = beside {
            beside.copy(encoder, &scene, &areas);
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
            let matrices = world_transforms(&frame.frame.property_trees);
            let regions = Regions::new(frame, &matrices, vec![whole_window(frame)], None);
            let data = self.prepare(frame, matrices, &regions)?;
            if !data.instances.is_empty() {
                let overdraw = self
                    .overdraw
                    .get_or_insert_with(|| overdraw::Overdraw::new(&self.device, &self.raster));
                let gpu = (&self.device, &self.queue);
                let raster = self.raster.bind(gpu, &self.draw_data, &data, size, scale)?;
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
            let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
            self.paint(
                list,
                vec![whole_window(list)],
                &overlay,
                encoder,
                clear,
                None,
            )?;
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
        let target = Target::new(&self.device, size);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let areas = vec![whole_window(&drag_frame)];
        self.paint(&drag_frame, areas, &target, &mut encoder, clear, None)?;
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
        self.draw_data.end_frame();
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
    /// through the tiles' textures.
    pub fn render_cached(&mut self, frame: &CommittedFrame) -> Result<wgpu::Texture, Error> {
        let viewport = frame.viewport;
        self.validate_frame(frame)?;
        let [width, height] = viewport.device.map(u64::from);
        let cache_bytes = width * height * 8;
        let room = TEXTURE_BUDGET.saturating_sub(self.resources.texture_bytes());
        let keeps_below = width * height * 12 <= room;
        if cache_bytes > room {
            self.tiles = None;
            self.tile_stats = TileStats::default();
            return self.render(frame);
        }
        let mut cache = self
            .tiles
            .take()
            .filter(|cache| cache.viewport == viewport)
            .unwrap_or_else(|| TileCache::new(&self.device, viewport, self.supports_view_formats));
        let tiles::Updates {
            tiles: updates,
            areas,
        } = cache.updates(frame, &self.resources);
        let changed = updates.iter().any(|update| *update != Update::Keep);
        let shifts = updates
            .iter()
            .any(|update| matches!(update, Update::Shift { .. }));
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
            rasterized: cache
                .tiles
                .iter()
                .filter(|tile| parts(&areas, tile.area).next().is_some())
                .count(),
            ..TileStats::default()
        };
        let drawn = FrameCounts::pixels(areas.iter().copied());
        let moved = FrameCounts::pixels(updates.iter().filter_map(|update| match *update {
            Update::Shift { destination, .. } => Some(destination),
            _ => None,
        }));
        // Without pixels to keep, one pass over the scene does it.
        if drawn == width * height {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.draw_scene(frame, &cache.scene, &mut encoder)?;
            cache.below = None;
            self.submit_frame(encoder)?;
        } else if changed {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            // Copies from the old scene complete before anything is put back
            // into it, including when the scroll shift overlaps.
            // A scroll moves the pixels without a look at what is kept.
            if shifts || !keeps_below {
                cache.below = None;
            }
            for (tile, update) in cache.tiles.iter_mut().zip(&updates) {
                match *update {
                    Update::Keep => stats.reused += 1,
                    Update::Rasterize(_) => {}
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
            if !areas.is_empty() {
                let kept = cache.previous.as_ref().filter(|_| keeps_below);
                self.paint(
                    frame,
                    areas,
                    &cache.scene,
                    &mut encoder,
                    wgpu::LoadOp::Load,
                    kept.map(|previous| (&previous.frame, &mut cache.below)),
                )?;
            }
            self.submit_frame(encoder)?;
        } else {
            stats.reused = updates.len();
        }
        cache.previous = Some(frame.clone());
        let cached_scene = cache.scene.clone();
        self.tile_stats = stats;
        self.tiles = Some(cache);
        if let Some(mut draw) = self.raster.counter.take() {
            draw.filled += self
                .effects
                .counter
                .take()
                .map_or(0, |counts| counts.filled);
            let counts = FrameCounts {
                frame: frame.id,
                window: viewport.device,
                drawn,
                moved,
                tiles: stats,
                draw,
            };
            eprintln!("{counts}");
        }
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

    /// Get everything ready that draws into some regions of the window.
    fn prepare(
        &mut self,
        frame: &CommittedFrame,
        matrices: Vec<Matrix>,
        regions: &Regions,
    ) -> Result<Prepared, Error> {
        self.validate_frame(frame)?;
        let areas: Vec<_> = regions
            .inside
            .iter()
            .map(|areas| areas.iter().copied().reduce(union))
            .collect();
        let visible = vellium_paint::visible_items(&frame.frame, &matrices, frame.viewport, &areas);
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
                (&frame.frame, &visible),
                frame.viewport,
                &matrices,
            )?
        };
        let drawn = areas[0].unwrap_or_else(|| whole_window(frame));
        Prepared::new(
            &self.device,
            &self.queue,
            &self.resources,
            (frame, &visible, drawn),
            (&paths, matrices, &regions.clips),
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

/// The group in `parent` that has `node` in it.
fn child_of(nodes: &[EffectNode], parent: EffectId, mut node: EffectId) -> Option<EffectId> {
    while node != parent && node != EffectId(0) {
        let ancestor = nodes[node.0 as usize].parent;
        if ancestor == parent {
            return Some(node);
        }
        node = ancestor;
    }
    None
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
    place_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    counter: Counter,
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
        let place_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vellium static draw place"),
            entries: &[buffer(
                0,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
                wgpu::BufferBindingType::Uniform,
            )],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vellium static draw layout"),
            bind_group_layouts: &[Some(&layout), Some(&texture_layout), Some(&place_layout)],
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
            place_layout,
            pipeline,
            sampler,
            counter: Counter::from_env(),
        }
    }

    fn layouts(&self) -> [Option<&wgpu::BindGroupLayout>; 3] {
        [
            Some(&self.layout),
            Some(&self.texture_layout),
            Some(&self.place_layout),
        ]
    }

    fn bind<'a>(
        &'a self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        kept: &DrawData,
        data: &'a Prepared,
        [width, height]: [u32; 2],
        scale: f32,
    ) -> Result<BoundRaster<'a>, Error> {
        let window = [0, 0, width, height];
        let transforms: Vec<_> = data
            .matrices
            .iter()
            .copied()
            .map(RasterTransform::new)
            .collect();
        let parts = Parts {
            viewport: [scale, 0.0, 0.0, 0.0],
            transforms: bytemuck::cast_slice(&transforms),
            clips: bytemuck::cast_slice(&data.clips),
            place: placement(window, [width, height]),
            instances: bytemuck::cast_slice(&data.instances),
        };
        Ok(BoundRaster {
            raster: self,
            groups: kept.upload(gpu, self, parts, &data.textures[1])?,
            textures: kept.textures(gpu.0, self, &data.textures),
            window,
            data,
            scale,
        })
    }

    /// The groups for the parts of a draw's data.
    fn groups(
        &self,
        device: &wgpu::Device,
        buffer: &wgpu::Buffer,
        [viewport, transforms, clips, place, instances]: &[Range<u64>; 5],
        paths: &wgpu::TextureView,
    ) -> Groups {
        let bound = |binding, range: &Range<u64>| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: range.start,
                size: wgpu::BufferSize::new(range.end - range.start),
            }),
        };
        let state = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vellium static draw state"),
            layout: &self.layout,
            entries: &[
                bound(0, viewport),
                bound(1, transforms),
                bound(2, clips),
                bound(3, instances),
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(paths),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let place = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vellium static draw window"),
            layout: &self.place_layout,
            entries: &[bound(0, place)],
        });
        Groups { state, place }
    }

    fn texture_group(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vellium static draw texture"),
            layout: &self.texture_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            }],
        })
    }
}

/// What the shader knows of a target: the origin of its area of the window, and
/// the size of its texture.
fn placement([x, y, ..]: PixelRect, [width, height]: [u32; 2]) -> [f32; 4] {
    [x as f32, y as f32, width as f32, height as f32]
}

struct BoundRaster<'a> {
    raster: &'a Raster,
    /// The place in them is that of a surface that shows the whole window.
    groups: Groups,
    textures: Vec<wgpu::BindGroup>,
    window: PixelRect,
    data: &'a Prepared,
    scale: f32,
}

impl BoundRaster<'_> {
    /// What `draw` needs to draw into a surface.
    fn place(&self, device: &wgpu::Device, surface: &Surface) -> wgpu::BindGroup {
        let size = surface.texture_size();
        if surface.area == self.window && size == [self.window[2], self.window[3]] {
            return self.groups.place.clone();
        }
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vellium static draw place"),
            contents: bytemuck::bytes_of(&placement(surface.area, size)),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vellium static draw place"),
            layout: &self.raster.place_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        })
    }

    /// Draw into a surface, and change only pixels in `area` of the window.
    fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        to: (&Surface, &wgpu::BindGroup),
        batches: &[Batch],
        area: PixelRect,
    ) {
        self.draw_with(&self.raster.pipeline, pass, to, batches, area);
    }

    fn draw_with(
        &self,
        pipeline: &wgpu::RenderPipeline,
        pass: &mut wgpu::RenderPass<'_>,
        (surface, place): (&Surface, &wgpu::BindGroup),
        batches: &[Batch],
        area: PixelRect,
    ) {
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.groups.state, &[]);
        pass.set_bind_group(2, place, &[]);
        for batch in batches {
            let Some(shown) = intersection(batch.scissor, area) else {
                continue;
            };
            let [x, y, w, h] = surface.within(shown);
            pass.set_scissor_rect(x, y, w, h);
            pass.set_bind_group(1, &self.textures[batch.texture], &[]);
            pass.draw(0..4, batch.indices.clone());
            if self.raster.counter.is_on() {
                let [_, _, width, height] = self.window;
                let counts = self.data.count(batch, shown, [width, height], self.scale);
                self.raster.counter.add(counts);
            }
        }
    }
}

struct Passes<'a> {
    device: &'a wgpu::Device,
    encoder: &'a mut wgpu::CommandEncoder,
    raster: BoundRaster<'a>,
    effects: &'a Effects,
    targets: &'a Targets,
    nodes: &'a [EffectNode],
    data: &'a Prepared,
    regions: &'a Regions,
    /// What is kept of the scene under a group, and whether it has all that is
    /// needed. If not, this draw adds that.
    below: Option<(&'a Below, bool)>,
    size: [u32; 2],
    scale: f32,
}

impl Passes<'_> {
    /// Draw a group into its target, which starts out as `load` says. What it
    /// draws outside `limit` is not needed.
    fn group(
        &mut self,
        group: EffectId,
        target: &Surface,
        limit: PixelRect,
        mut batches: &[Batch],
        mut load: wgpu::LoadOp<wgpu::Color>,
    ) {
        let regions = self.regions;
        let within = |areas: &[PixelRect]| parts(areas, limit).collect::<Vec<_>>();
        let mut areas = within(&regions.inside[group.0 as usize]);
        if let Some((below, true)) = self.below
            && group == EffectId(0)
        {
            below.surface.copy(self.encoder, target, &areas);
            let under =
                |batch: &&Batch| child_of(self.nodes, group, batch.effect) != Some(below.id);
            batches = &batches[batches.iter().take_while(under).count()..];
        }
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
                let child = child_of(self.nodes, group, first.effect)
                    .expect("effect tree encloses its batches");
                count = batches
                    .iter()
                    .take_while(|batch| child_of(self.nodes, group, batch.effect) == Some(child))
                    .count();
                let child_batches = &batches[..count];
                if let Some(layer) = self.layer(child, child_batches) {
                    if !round.has_room(layer.area) {
                        self.round(target, &areas, std::mem::take(&mut round), &mut load);
                    }
                    if parts(&areas, layer.area).next().is_some() {
                        round.composite(layer);
                    }
                } else {
                    self.round(target, &areas, std::mem::take(&mut round), &mut load);
                    self.start(target, &mut load);
                    areas = within(&regions.outside[child.0 as usize]);
                    self.isolated(child, target, &areas, child_batches);
                }
            }
            batches = &batches[count..];
        }
        self.round(target, &areas, round, &mut load);
        self.start(target, &mut load);
    }

    /// Clear a target that no pass has drawn to yet.
    fn start(&mut self, target: &Surface, load: &mut wgpu::LoadOp<wgpu::Color>) {
        if !matches!(load, wgpu::LoadOp::Load) {
            let load = std::mem::replace(load, wgpu::LoadOp::Load);
            drop(target.target.pass(self.encoder, load));
        }
    }

    /// A group that can share a texture with others: it has nothing to it but
    /// opacity and a clip.
    fn layer<'b>(&self, id: EffectId, batches: &'b [Batch]) -> Option<Layer<'b>> {
        let effect = &self.nodes[id.0 as usize];
        let clip = self.regions.clips[id.0 as usize];
        let (batches, cut) = self.split_mask(id, batches);
        let plain = effect.is_plain()
            && effect.compose == vellium_paint::Compose::Over
            && batches.iter().all(|batch| batch.effect == id)
            && cut.is_none_or(|(mask, cut)| cut.iter().all(|batch| batch.effect == mask));
        plain.then(|| {
            let ink = self.ink(id, batches).zip(clip);
            let mut area = ink.and_then(|(ink, clip)| intersection(ink, clip));
            if let Some((mask, cut)) = cut {
                let ink = area.zip(self.ink(mask, cut));
                area = ink.and_then(|(area, ink)| intersection(area, ink));
            }
            Layer {
                batches,
                cut: cut.map(|(_, cut)| cut),
                area: area.unwrap_or_default(),
                opacity: effect.opacity,
                mask: self.data.masks[id.0 as usize].composite,
            }
        })
    }

    /// The batches of a group without those of its mask, which come last, and the
    /// mask with those.
    fn split_mask<'b>(
        &self,
        id: EffectId,
        batches: &'b [Batch],
    ) -> (&'b [Batch], Option<(EffectId, &'b [Batch])>) {
        let Some(mask) = self.regions.masks[id.0 as usize] else {
            return (batches, None);
        };
        let content = |batch: &&Batch| {
            child_of(self.nodes, id, batch.effect).is_none_or(|child| child != mask)
        };
        let (content, cut) = batches.split_at(batches.iter().take_while(content).count());
        (content, Some((mask, cut)))
    }

    fn round(
        &mut self,
        target: &Surface,
        areas: &[PixelRect],
        round: Round<'_>,
        load: &mut wgpu::LoadOp<wgpu::Color>,
    ) {
        if round.steps.is_empty() {
            return;
        }
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let mut composites = Vec::new();
        let drawn = round.layers.iter();
        let drawn = drawn.flat_map(|layer| parts(areas, layer.area));
        if let Some(around) = drawn.reduce(union) {
            let shared = self.targets.part(self.device, around, self.size);
            let place = self.raster.place(self.device, &shared);
            let mut pass = shared.target.pass(self.encoder, clear);
            for layer in &round.layers {
                for area in parts(areas, layer.area) {
                    self.raster
                        .draw(&mut pass, (&shared, &place), layer.batches, area);
                }
            }
            drop(pass);
            let cuts = self.cuts((&shared, around), areas, &round.layers);
            let masks: Vec<_> = round
                .layers
                .iter()
                .filter_map(|layer| Some((layer.mask?, layer.area)))
                .flat_map(|(mask, area)| parts(areas, area).map(move |area| (mask, area)))
                .collect();
            let mask = (!masks.is_empty()).then(|| self.mask(around, &masks));
            composites.extend(round.layers.iter().map(|layer| {
                let mask = match (layer.mask, layer.cut) {
                    (Some(_), _) => mask.as_ref(),
                    (None, Some(_)) => cuts.as_ref(),
                    (None, None) => None,
                };
                let shared_view = &shared.target.view;
                let mask_view = mask.map_or(shared_view, |mask| &mask.target.view);
                self.effects.bind(
                    self.device,
                    [shared_view, shared_view, mask_view],
                    Params::opacity(layer.opacity)
                        .with_mask(mask.is_some())
                        .between(&shared, target),
                )
            }));
        }
        let place = self.raster.place(self.device, target);
        let load = std::mem::replace(load, wgpu::LoadOp::Load);
        let mut pass = target.target.pass(self.encoder, load);
        for step in &round.steps {
            match *step {
                Step::Draw(batches) => {
                    for &area in areas {
                        self.raster.draw(&mut pass, (target, &place), batches, area);
                    }
                }
                Step::Composite(index) => {
                    for area in parts(areas, round.layers[index].area) {
                        let area = Some(target.within(area));
                        self.effects
                            .run(&mut pass, &composites[index], Compose::Over, area);
                    }
                }
            }
        }
    }

    /// Draws the masks of layers into a surface like the one that has the layers.
    /// Those that also have a clip are cut down to their masks there.
    fn cuts(
        &mut self,
        (shared, around): (&Surface, PixelRect),
        areas: &[PixelRect],
        layers: &[Layer<'_>],
    ) -> Option<Surface> {
        if layers.iter().all(|layer| layer.cut.is_none()) {
            return None;
        }
        let cuts = self.targets.part(self.device, around, self.size);
        let place = self.raster.place(self.device, &cuts);
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let mut pass = cuts.target.pass(self.encoder, clear);
        for layer in layers {
            for area in parts(areas, layer.area) {
                let batches = layer.cut.unwrap_or_default();
                self.raster.draw(&mut pass, (&cuts, &place), batches, area);
            }
        }
        drop(pass);
        let clipped = layers
            .iter()
            .filter(|layer| layer.cut.is_some() && layer.mask.is_some());
        let shown: Vec<_> = clipped.flat_map(|layer| parts(areas, layer.area)).collect();
        if !shown.is_empty() {
            let bind = self.effects.bind(
                self.device,
                [&cuts.target.view; 3],
                Params::opacity(1.0).between(&cuts, shared),
            );
            self.composite(shared, &bind, Compose::Within, &shown);
        }
        Some(cuts)
    }

    /// Rasterize mask instances, each in its own part of an area. The rest stays
    /// transparent, so callers sample a mask only inside those.
    fn mask(&mut self, area: PixelRect, masks: &[(u32, PixelRect)]) -> Surface {
        let mask = self.targets.part(self.device, area, self.size);
        let place = self.raster.place(self.device, &mask);
        let batches: Vec<_> = masks
            .iter()
            .map(|&(index, scissor)| Batch {
                indices: index..index + 1,
                effect: EffectId(0),
                texture: 0,
                scissor,
            })
            .collect();
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let mut pass = mask.target.pass(self.encoder, clear);
        self.raster.draw(&mut pass, (&mask, &place), &batches, area);
        drop(pass);
        mask
    }

    /// Another surface with the same pixels in some parts of its area. Outside
    /// the first one they are transparent.
    fn copy(&mut self, from: &Surface, area: PixelRect, areas: &[PixelRect]) -> Surface {
        let copy = self.targets.part(self.device, area, self.size);
        if intersection(area, from.area) != Some(area) {
            let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
            drop(copy.target.pass(self.encoder, clear));
        }
        from.copy(self.encoder, &copy, areas);
        copy
    }

    /// The device pixels that can have a color in the target of group `id`
    /// before its own filters: what its batches draw within, and as far as the
    /// groups inside it spread that. The rest stays transparent, and with it
    /// `over` and every blend mode leave the parent exactly as it was.
    fn ink(&self, id: EffectId, batches: &[Batch]) -> Option<PixelRect> {
        let window = [0, 0, self.size[0], self.size[1]];
        let join = |a: Option<PixelRect>, b: Option<PixelRect>| match (a, b) {
            (Some(a), Some(b)) => Some(union(a, b)),
            (a, b) => a.or(b),
        };
        let seen = |batch: &Batch| {
            let mut ink = self.data.ink(batch, self.size, self.scale);
            let mut node = batch.effect;
            while node != id && node != EffectId(0) {
                let at = node.0 as usize;
                let spread = ink.map(|ink| grown(ink, self.regions.spread[at], window));
                ink = spread
                    .zip(self.regions.clips[at])
                    .and_then(|(ink, clip)| intersection(ink, clip));
                // It blurs what is under it as far as it goes.
                ink = join(ink, self.regions.backdrops[at]);
                node = self.nodes[at].parent;
            }
            ink
        };
        batches.iter().map(seen).fold(None, join)
    }

    /// Draw a group on its own and bring it into some areas of its parent.
    fn isolated(
        &mut self,
        id: EffectId,
        parent: &Surface,
        around: &[PixelRect],
        batches: &[Batch],
    ) {
        use vellium_paint::Compose as Kind;
        let effect = &self.nodes[id.0 as usize];
        let compose = match effect.compose {
            Kind::Over if effect.blend == BlendMode::Normal => Compose::Over,
            Kind::Over => Compose::Replace,
            Kind::Masks => Compose::Within,
            Kind::Layer(MaskCompose::In) => Compose::Within,
            Kind::Layer(MaskCompose::Out) => Compose::Out,
            Kind::Layer(MaskCompose::Cut) => Compose::Cut,
            Kind::Layer(MaskCompose::Xor) => Compose::Xor,
            Kind::Layer(MaskCompose::Over | MaskCompose::Plus) => Compose::Over,
        };
        // Also where it draws nothing at all.
        let clears = effect.compose != Kind::Over && compose.clears();
        let (batches, cut) = self.split_mask(id, batches);
        let masks = self.data.masks[id.0 as usize];
        let window = [0, 0, self.size[0], self.size[1]];
        let below = self.below.filter(|(below, _)| below.id == id);
        let known = below.is_some_and(|(_, ready)| ready);
        if !known
            && let Some((index, backdrop)) =
                masks.backdrop.zip(self.regions.backdrops[id.0 as usize])
        {
            let shown: Vec<_> = parts(around, backdrop).collect();
            let areas = backdrop_sources(&shown, &effect.backdrop, self.scale, window);
            if let Some(area) = areas.iter().copied().reduce(union) {
                let original = self.copy(parent, area, &areas);
                let filtered = self
                    .effects
                    .filter(
                        (self.device, self.targets),
                        self.encoder,
                        original.clone(),
                        &areas,
                        (self.size, self.scale),
                        true,
                    )
                    .apply(&effect.backdrop);
                let masks: Vec<_> = shown.iter().map(|&area| (index, area)).collect();
                let mask = self.mask(area, &masks);
                if let Some((id, batches)) = cut {
                    self.isolated(id, &mask, &shown, batches);
                }
                let bind = self.effects.bind(
                    self.device,
                    [&filtered, &original, &mask].map(|surface| &surface.target.view),
                    Params::backdrop(effect.opacity).between(&original, parent),
                );
                self.composite(parent, &bind, Compose::Replace, &shown);
            }
        }
        if let Some((below, false)) = below {
            parent.copy(self.encoder, &below.surface, around);
        }
        let reach = if clears {
            parent.area
        } else if let Some(ink) = self.ink(id, batches) {
            grown(ink, self.regions.spread[id.0 as usize], window)
        } else {
            return;
        };
        let mut limit = self.regions.clips[id.0 as usize];
        if let Some((mask, batches)) = cut {
            let ink = limit.zip(self.ink(mask, batches));
            limit = ink.and_then(|(limit, ink)| intersection(limit, ink));
        }
        let shown: Vec<_> = limit
            .and_then(|limit| intersection(reach, limit))
            .into_iter()
            .flat_map(|area| parts(around, area))
            .collect();
        let areas: Vec<_> = parts(&self.regions.inside[id.0 as usize], reach).collect();
        let Some(area) = areas
            .iter()
            .copied()
            .reduce(union)
            .filter(|_| !shown.is_empty())
        else {
            return;
        };
        let group = self.targets.part(self.device, area, self.size);
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        self.group(id, &group, reach, batches, clear);
        let filtered = self
            .effects
            .filter(
                (self.device, self.targets),
                self.encoder,
                group,
                &areas,
                (self.size, self.scale),
                false,
            )
            .apply(&effect.filters);
        if let Some((id, batches)) = cut {
            self.isolated(id, &filtered, &shown, batches);
        }
        let mask = masks.composite.map(|index| {
            let masks: Vec<_> = shown.iter().map(|&area| (index, area)).collect();
            self.mask(area, &masks)
        });
        if clears && let Some(mask) = &mask {
            // What is there stays as it is outside of the clip.
            let original = self.copy(parent, area, &shown);
            let changed = self.copy(parent, area, &shown);
            let bind = self.effects.bind(
                self.device,
                [&filtered.target.view; 3],
                Params::opacity(effect.opacity).between(&filtered, &changed),
            );
            self.composite(&changed, &bind, compose, &shown);
            let bind = self.effects.bind(
                self.device,
                [&changed, &original, mask].map(|surface| &surface.target.view),
                Params::backdrop(1.0).between(&changed, parent),
            );
            self.composite(parent, &bind, Compose::Replace, &shown);
            return;
        }
        let (backdrop, params) = if compose != Compose::Replace {
            (filtered.clone(), Params::opacity(effect.opacity))
        } else {
            (
                self.copy(parent, area, &shown),
                Params::blend(effect.blend, effect.opacity),
            )
        };
        let mask_view = mask.as_ref().unwrap_or(&filtered);
        let bind = self.effects.bind(
            self.device,
            [&filtered, &backdrop, mask_view].map(|surface| &surface.target.view),
            params.with_mask(mask.is_some()).between(&filtered, parent),
        );
        self.composite(parent, &bind, compose, &shown);
    }

    /// Bring what is bound into some areas of a target.
    fn composite(
        &mut self,
        target: &Surface,
        bind: &wgpu::BindGroup,
        compose: Compose,
        areas: &[PixelRect],
    ) {
        let mut pass = target.target.pass(self.encoder, wgpu::LoadOp::Load);
        for &area in areas {
            self.effects
                .run(&mut pass, bind, compose, Some(target.within(area)));
        }
    }
}
