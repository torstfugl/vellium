// SPDX-License-Identifier: MIT
//! Decode and execute document-thread Canvas 2D commands on the render device.

mod batch;
mod hairline;
mod text;
mod wire;
mod within;

pub use batch::{Batch, tiles};
pub use within::within;

use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::Arc,
    time::Instant,
};

use skrifa::raw::{FileRef, TableProvider};
use vellium_types::{DocumentId, NodeId, fragment::Filter, render::FontInstanceId};
use vello::{
    Scene,
    kurbo::{Affine, BezPath, Cap, Join, Rect, Shape, Stroke, Vec2},
    peniko::{
        Blob, Brush, Color, Compose, Extend, Fill, FontData, ImageAlphaType, ImageBrush, ImageData,
        ImageFormat, ImageQuality, ImageSampler,
    },
};

use wire::{Command, Draw, Paint, Run};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Source {
    Canvas(NodeId),
    Decoded(u32),
}

/// Ordered canvas pixels. A resize needs no device allocation until a
/// draw actually produces pixels. A spilled image is straight RGBA8 and
/// can be sampled directly by Vello without restoring a persistent texture.
#[derive(Clone, Debug)]
pub enum Bitmap {
    Blank([u32; 2]),
    Resident(wgpu::Texture),
    Spilled(ImageData),
}

impl Bitmap {
    pub fn size(&self) -> [u32; 2] {
        match self {
            Self::Blank(size) => *size,
            Self::Resident(texture) => [texture.width(), texture.height()],
            Self::Spilled(image) => [image.width, image.height],
        }
    }
}

/// GPU image at the ordered draw's source version. Decoded images may occupy
/// part of an atlas page, while canvas snapshots own their entire texture.
#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub texture: wgpu::Texture,
    pub origin: [u32; 2],
    pub size: [u32; 2],
    /// The size that the canvas knows the image by, which is larger where no
    /// texture can have all of it.
    pub natural: [u32; 2],
    pub premultiplied: bool,
}

#[derive(Clone, Debug)]
pub struct Font {
    data: FontData,
    size: f32,
    coords: Arc<[i16]>,
    /// Color glyphs already carry their own paint and bypass the grayscale correction.
    color: bool,
}

impl Font {
    pub fn new(bytes: Arc<[u8]>, index: u32, size: f32, coords: Arc<[i16]>) -> Result<Self, Error> {
        if !size.is_finite() || size <= 0.0 {
            return Err("invalid canvas font size".into());
        }
        let face = match FileRef::new(&bytes)? {
            FileRef::Collection(fonts) => fonts.get(index)?,
            FileRef::Font(font) if index == 0 => font,
            FileRef::Font(_) => return Err("canvas font index is outside its collection".into()),
        };
        let color = face.colr().is_ok() || face.sbix().is_ok() || face.cbdt().is_ok();
        Ok(Self {
            data: FontData::new(Blob::new(Arc::new(bytes)), index),
            size,
            coords,
            color,
        })
    }
}

#[derive(Debug)]
pub enum TextPaint {
    Solid([f32; 4]),
    Texture(wgpu::Texture),
}

pub trait Inputs {
    fn image(&self, source: Source) -> Option<Image>;

    fn canvas_bitmap(&self, id: NodeId) -> Option<&Bitmap>;

    fn font(&self, id: FontInstanceId) -> Option<Font>;

    /// Apply the document renderer's grayscale coverage transfer to an
    /// isolated glyph mask, using the text paint's sRGB color per pixel.
    fn colorize_text(&self, mask: wgpu::Texture, paint: TextPaint) -> wgpu::Texture;

    /// Filter an isolated drawing operation in bitmap coordinates. Texture
    /// input and output have straight RGBA8 alpha, as used by Vello.
    fn filter(&self, source: wgpu::Texture, filters: &[Filter]) -> wgpu::Texture;
}

/// Mutable drawing context. The resident bitmap and draw state advance
/// together only after a validated submit finishes encoding.
#[derive(Clone, Debug, Default)]
pub struct Context {
    state: State,
    stack: Vec<State>,
    path: BezPath,
}

#[derive(Clone, Debug)]
struct State {
    matrix: Affine,
    fill: Paint,
    stroke: Paint,
    outline: Stroke,
    alpha: f32,
    compose: Compose,
    quality: ImageQuality,
    clips: Vec<(Arc<BezPath>, Fill)>,
    filters: Arc<[Filter]>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            matrix: Affine::IDENTITY,
            fill: Color::BLACK.into(),
            stroke: Color::BLACK.into(),
            outline: Stroke::new(1.0)
                .with_caps(Cap::Butt)
                .with_join(Join::Miter)
                .with_miter_limit(10.0),
            alpha: 1.0,
            compose: Compose::SrcOver,
            quality: ImageQuality::Medium,
            clips: Vec::new(),
            filters: Arc::new([]),
        }
    }
}

/// The canvas renderer of one window. It owns the window's only Vello
/// renderer, which also draws the document's vector paths (see
/// [`Renderer::vello_mut`]): Vello keeps about 165 MiB of working buffers per
/// renderer for as long as it lives, so every document and every route shares
/// this one and it is dropped while nothing draws ([`Renderer::release_vello`]).
pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    vello: Option<vello::Renderer>,
    vello_used: Instant,
    documents: HashMap<DocumentId, DocumentState>,
}

/// What the renderer keeps for one document: its source images registered
/// with Vello, and the fonts already reported missing.
#[derive(Default)]
struct DocumentState {
    missing_fonts: HashSet<FontInstanceId>,
    cached_images: HashMap<Source, (Image, ImageData)>,
}

impl fmt::Debug for Renderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanvasRenderer").finish_non_exhaustive()
    }
}

/// Vello options for a renderer on `device`.
///
/// WARP, Direct3D 12's software adapter ("Microsoft Basic Render Driver", the
/// only D3D12 adapter in VMs without a D3D12 GPU driver), jumps to a null
/// address while executing Vello's `flatten` compute shader, with either the
/// FXC or the DXC shader compiler. On WARP, Vello therefore runs the stages
/// before fine rasterization on the CPU, which is where WARP runs them anyway.
///
/// On OpenGL/GLES, `wgpu-hal` serializes context activation behind a single
/// EGL context lock; initializing Vello shaders on one thread avoids cross-
/// thread `eglMakeCurrent` contention across drivers.
pub fn vello_options(device: &wgpu::Device) -> vello::RendererOptions {
    let info = device.adapter_info();
    let defaults = vello::RendererOptions::default();
    vello::RendererOptions {
        antialiasing_support: vello::AaSupport::area_only(),
        use_cpu: vello_stages_on_cpu(info.backend, info.device_type),
        num_init_threads: vello_init_threads(info.backend, defaults.num_init_threads),
        ..defaults
    }
}

fn vello_stages_on_cpu(backend: wgpu::Backend, device_type: wgpu::DeviceType) -> bool {
    backend == wgpu::Backend::Dx12 && device_type == wgpu::DeviceType::Cpu
}

fn vello_init_threads(
    backend: wgpu::Backend,
    default: Option<std::num::NonZeroUsize>,
) -> Option<std::num::NonZeroUsize> {
    if backend == wgpu::Backend::Gl {
        std::num::NonZeroUsize::new(1)
    } else {
        default
    }
}

impl Renderer {
    /// A renderer with its Vello renderer already built.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, Error> {
        let mut renderer = Self::lazy(device, queue);
        renderer.vello_mut()?;
        Ok(renderer)
    }

    /// A renderer that builds its Vello renderer when first needed.
    pub fn lazy(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
            vello: None,
            vello_used: Instant::now(),
            documents: HashMap::new(),
        }
    }

    /// Use an already built Vello renderer, such as the one startup validated.
    pub fn install_vello(&mut self, vello: vello::Renderer) {
        self.vello = Some(vello);
    }

    /// The window's Vello renderer, built on first use.
    pub fn vello_mut(&mut self) -> Result<&mut vello::Renderer, Error> {
        self.vello_used = Instant::now();
        if self.vello.is_none() {
            self.vello = Some(vello::Renderer::new(
                &self.device,
                vello_options(&self.device),
            )?);
        }
        Ok(self.vello.as_mut().expect("Vello is initialized"))
    }

    /// When the Vello renderer was last needed, or `None` while there is none.
    pub fn vello_used(&self) -> Option<Instant> {
        self.vello.as_ref().map(|_| self.vello_used)
    }

    /// Drop the Vello renderer and everything registered with it. The next
    /// draw builds a new one; bitmaps live in the caller's textures, so no
    /// pixels are lost.
    pub fn release_vello(&mut self) {
        for document in self.documents.values_mut() {
            document.cached_images.clear();
        }
        self.vello = None;
    }

    /// Forget everything the renderer holds for a retired document.
    pub fn retire_document(&mut self, document: DocumentId) {
        if let Some(state) = self.documents.remove(&document)
            && let Some(vello) = &mut self.vello
        {
            for (_, image) in state.cached_images.into_values() {
                vello.unregister_texture(image);
            }
        }
    }

    /// Replay consecutive streams into a fresh bitmap version. State-only submits
    /// return no replacement and keep the last bitmap version visible.
    pub fn submit<'a>(
        &mut self,
        document: DocumentId,
        id: NodeId,
        context: &mut Context,
        bitmap: &Bitmap,
        streams: impl Iterator<Item = &'a [u8]>,
        inputs: &impl Inputs,
    ) -> Result<Option<wgpu::Texture>, Error> {
        self.vello_mut()?;
        let mut next = context.clone();
        let mut playback = Playback {
            renderer: self,
            document,
            inputs,
            id,
            bitmap: bitmap.clone(),
            scene: Scene::new(),
            overrides: Vec::new(),
            images: HashMap::new(),
            pending: false,
            batch: Batch::default(),
            changed: false,
        };
        for stream in streams {
            playback.play(wire::decode(stream)?, &mut next)?;
        }
        playback.finish_batch()?;
        *context = next;
        Ok(match &playback.bitmap {
            Bitmap::Resident(texture) if playback.changed => Some(texture.clone()),
            _ => None,
        })
    }

    /// Forget a source whose bitmap was replaced or freed by the queue.
    pub fn forget(&mut self, document: DocumentId, source: Source) {
        let cached = self
            .documents
            .get_mut(&document)
            .and_then(|state| state.cached_images.remove(&source));
        if let Some((_, image)) = cached
            && let Some(vello) = &mut self.vello
        {
            vello.unregister_texture(image);
        }
    }

    fn cached_image(&mut self, document: DocumentId, source: Source, pixels: Image) -> ImageData {
        if let Some((current, image)) = self
            .documents
            .get(&document)
            .and_then(|state| state.cached_images.get(&source))
            && *current == pixels
        {
            return image.clone();
        }
        self.forget(document, source);
        let image = self.register(&pixels);
        self.documents
            .entry(document)
            .or_default()
            .cached_images
            .insert(source, (pixels, image.clone()));
        image
    }

    /// The Vello renderer for a submit in progress, which built it first.
    fn vello(&mut self) -> &mut vello::Renderer {
        self.vello.as_mut().expect("a submit builds Vello first")
    }

    /// Has the Vello renderer, which has to be there, draw from a texture.
    pub fn register(&mut self, image: &Image) -> ImageData {
        let [width, height] = image.size;
        let image_data = ImageData {
            data: Blob::new(Arc::new([])),
            format: ImageFormat::Rgba8,
            alpha_type: if image.premultiplied {
                ImageAlphaType::AlphaPremultiplied
            } else {
                ImageAlphaType::Alpha
            },
            width,
            height,
        };
        self.vello().override_image(
            &image_data,
            Some(wgpu::TexelCopyTextureInfoBase {
                texture: image.texture.clone(),
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: image.origin[0],
                    y: image.origin[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            }),
        );
        image_data
    }

    /// Forgets what [`Self::register`] gave.
    pub fn unregister(&mut self, image: ImageData) {
        if let Some(vello) = &mut self.vello {
            vello.unregister_texture(image);
        }
    }

    /// Draws a scene on a new texture. The Vello renderer has to be there.
    pub fn render(&mut self, scene: &Scene, size: [u32; 2]) -> Result<wgpu::Texture, Error> {
        let [width, height] = size;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vellium canvas bitmap"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let Self {
            device,
            queue,
            vello,
            documents,
            ..
        } = self;
        let vello = vello.as_mut().expect("a submit builds Vello first");
        vello.render_to_texture(
            device,
            queue,
            scene,
            &texture.create_view(&Default::default()),
            &vello::RenderParams {
                base_color: Color::TRANSPARENT,
                width,
                height,
                antialiasing_method: vello::AaConfig::Area,
            },
        )?;
        // Vello 0.12 takes a fast path for patchless scenes (such as solid
        // paths or text coverage masks) that returns an empty atlas size and
        // replaces its persistent image atlas with a 1x1 texture without
        // invalidating ImageCache residency. Re-mark cached overrides dirty so
        // the next scene that samples them copies them back into the new atlas.
        if scene.encoding().resources.patches.is_empty() {
            // The atlas is the window's, so every document's overrides need
            // copying back, not only the document being drawn.
            for state in documents.values() {
                for (_, image) in state.cached_images.values() {
                    vello.mark_override_image_dirty(image);
                }
            }
        }
        Ok(texture)
    }
}

struct Playback<'a, I> {
    renderer: &'a mut Renderer,
    document: DocumentId,
    inputs: &'a I,
    id: NodeId,
    bitmap: Bitmap,
    scene: Scene,
    overrides: Vec<ImageData>,
    /// Each with how much smaller it is than its natural size.
    images: HashMap<Source, (ImageData, [f64; 2])>,
    pending: bool,
    batch: Batch,
    changed: bool,
}

impl<I: Inputs> Playback<'_, I> {
    fn play(&mut self, commands: Vec<Command<'_>>, context: &mut Context) -> Result<(), Error> {
        let mut paths = HashMap::new();
        let mut paints = HashMap::new();
        let mut previous = self.pending;
        for command in commands {
            let state = &mut context.state;
            // State and path commands always run. Defer rasterizing the
            // previous stream until we know whether the next draw erases
            // it. Preserve the normal RGBA8 boundary for partial updates.
            if previous
                && matches!(
                    command,
                    Command::DrawRect(..)
                        | Command::Image(..)
                        | Command::DrawPath(Draw::Fill | Draw::Stroke, ..)
                        | Command::Text(..)
                        | Command::Pixels(..)
                        | Command::Erase
                )
            {
                let erases = match command {
                    Command::DrawRect(Draw::Clear, rect) => {
                        state.clears_bitmap(rect, self.bounds())
                    }
                    Command::Erase => true,
                    _ => false,
                };
                if !erases {
                    self.finish_batch()?;
                }
                previous = false;
            }
            match command {
                Command::Save => context.stack.push(state.clone()),
                Command::Restore => {
                    if let Some(frame) = context.stack.pop() {
                        *state = frame;
                    }
                }
                Command::Begin => context.path.truncate(0),
                Command::Path(command) => command.append(&mut context.path, state.matrix),
                Command::Transform(matrix) => state.matrix = matrix,
                Command::DefinePath(id, path) => {
                    if paths.insert(id, path).is_some() {
                        return Err("duplicate JCV1 path ID".into());
                    }
                }
                Command::DefinePaint(id, paint) => {
                    if paints.insert(id, paint).is_some() {
                        return Err("duplicate JCV1 paint ID".into());
                    }
                }
                Command::SetPaint(stroke, id) => {
                    let paint = paints.get(&id).ok_or("undefined JCV1 paint")?;
                    if stroke {
                        state.stroke = paint.clone()
                    } else {
                        state.fill = paint.clone()
                    }
                }
                Command::DrawPath(draw, id, rule) => {
                    let path = if id == 0 {
                        &context.path
                    } else {
                        paths.get(&id).ok_or("undefined JCV1 path")?
                    };
                    if draw == Draw::Clip {
                        let clip = if id == 0 {
                            path.clone()
                        } else {
                            state.matrix * path
                        };
                        let clip =
                            within(&clip, None, Affine::IDENTITY, self.bounds()).unwrap_or(clip);
                        state.clips.push((Arc::new(clip), rule));
                    } else if state.invertible() {
                        // The default path stores points at creation time. Strokes
                        // use the active transform for line width and dash geometry.
                        if id == 0 {
                            self.shape(state, draw, rule, &(state.matrix.inverse() * path))?;
                        } else {
                            self.shape(state, draw, rule, path)?;
                        }
                    }
                }
                Command::DrawRect(draw, rect) if state.invertible() => {
                    if draw == Draw::Clear {
                        self.clear(state, rect)?;
                    } else if draw == Draw::Stroke && (rect.width() == 0.0 || rect.height() == 0.0)
                    {
                        let mut path = BezPath::new();
                        path.move_to((rect.x0, rect.y0));
                        path.line_to((rect.x1, rect.y1));
                        self.shape(state, draw, Fill::NonZero, &path)?;
                    } else {
                        self.shape(state, draw, Fill::NonZero, &rect)?;
                    }
                }
                Command::Sampling(alpha, compose, quality) => {
                    state.alpha = alpha;
                    state.compose = compose;
                    state.quality = quality;
                }
                Command::Stroke(outline) => state.outline = outline,
                Command::Image(source, src, dst) if state.invertible() => {
                    self.draw_image(state, source, src, dst)?
                }
                Command::Text(stroke, runs) if state.invertible() => {
                    self.text(state, stroke, runs)?
                }
                Command::Pixels(origin, size, rgba) => self.put_pixels(origin, size, rgba)?,
                Command::Erase => self.erase(),
                Command::Filters(filters) => state.filters = filters.into(),
                Command::DrawRect(..)
                | Command::Image(..)
                | Command::Text(..)
                | Command::IgnoreFilter => {}
            }
        }
        Ok(())
    }

    fn size(&self) -> [u32; 2] {
        self.bitmap.size()
    }

    fn bounds(&self) -> Rect {
        let [w, h] = self.size().map(f64::from);
        Rect::new(0.0, 0.0, w, h)
    }

    fn register_bitmap(&mut self, texture: wgpu::Texture) -> ImageData {
        self.batch.add_image(texture.width(), texture.height());
        let image = self.renderer.register(&Image {
            size: [texture.width(), texture.height()],
            natural: [texture.width(), texture.height()],
            texture,
            origin: [0, 0],
            premultiplied: false,
        });
        self.overrides.push(image.clone());
        image
    }

    fn previous_image(&mut self) -> Option<ImageData> {
        match &self.bitmap {
            Bitmap::Resident(texture) => Some(self.register_bitmap(texture.clone())),
            Bitmap::Spilled(image) => Some(image.clone()),
            Bitmap::Blank(_) => None,
        }
    }

    fn begin_batch(&mut self) {
        if !self.pending {
            if let Some(bitmap) = self.previous_image() {
                self.scene.draw_image(
                    image_brush(&bitmap, ImageQuality::Low, 1.0),
                    Affine::IDENTITY,
                );
            }
            self.pending = true;
        }
    }

    fn finish_batch(&mut self) -> Result<(), Error> {
        if self.pending {
            self.bitmap = Bitmap::Resident(self.renderer.render(&self.scene, self.size())?);
            self.scene.reset();
            self.batch = Batch::default();
            self.pending = false;
            self.changed = true;
        }
        Ok(())
    }

    /// Start or continue a batch that has room for a draw within `area`, its
    /// clips and, for other than source-over, its layer.
    fn reserve(&mut self, state: &State, area: Rect, layer: bool) -> Result<(), Error> {
        let mut visible = self.bounds();
        let mut cost = if layer { tiles(visible) } else { 0.0 };
        for (path, _) in &state.clips {
            visible = visible.intersect(path.control_box());
            cost += tiles(visible);
        }
        cost += tiles(area.intersect(visible));
        if self.batch.is_full(cost) {
            self.finish_batch()?;
        }
        self.begin_batch();
        self.batch.add_tiles(cost);
        Ok(())
    }

    /// Draw an operation that touches only `area` of the bitmap.
    fn draw(
        &mut self,
        state: &State,
        area: Rect,
        operation: impl FnOnce(&mut Scene),
    ) -> Result<(), Error> {
        let bounds = self.bounds();
        let area = if state.filters.is_empty() {
            area
        } else {
            bounds
        };
        self.reserve(state, area, state.compose != Compose::SrcOver)?;
        let scene = &mut self.scene;
        push_clips(scene, state);
        if state.compose != Compose::SrcOver {
            push_composite(scene, state.compose, Affine::IDENTITY, &bounds);
        }
        if state.filters.is_empty() {
            operation(scene);
        } else {
            // No clip or destination participates in the filter input. The
            // resulting bitmap is clipped and composited as one draw below.
            let mut isolated = Scene::new();
            operation(&mut isolated);
            let pixels = self.renderer.render(&isolated, self.size())?;
            let filtered = self.inputs.filter(pixels, &state.filters);
            let image = self.register_bitmap(filtered);
            self.scene.draw_image(
                image_brush(&image, ImageQuality::Low, 1.0),
                Affine::IDENTITY,
            );
        }
        if state.compose != Compose::SrcOver {
            self.scene.pop_layer();
        }
        pop_clips(&mut self.scene, state);
        Ok(())
    }

    fn shape(
        &mut self,
        state: &State,
        draw: Draw,
        rule: Fill,
        shape: &impl Shape,
    ) -> Result<(), Error> {
        let paint = if draw == Draw::Stroke {
            &state.stroke
        } else {
            &state.fill
        };
        let paint = self.resolve(paint, state)?;
        let stroke = (draw == Draw::Stroke).then_some(&state.outline);
        if let Some(path) = within(shape, stroke, state.matrix, self.bounds()) {
            let rule = if stroke.is_some() {
                Fill::NonZero
            } else {
                rule
            };
            let brush = paint.brush.clone().multiply_alpha(state.alpha);
            let moved = paint.moved(state.matrix).unwrap_or_default();
            return self.draw(state, path.bounding_box(), |scene| {
                let brush_transform = Some(state.matrix * moved);
                scene.fill(rule, Affine::IDENTITY, &brush, brush_transform, &path);
            });
        }
        if draw == Draw::Stroke
            && let Some((image, transform)) = hairline::rasterize(
                shape,
                &state.outline,
                state.matrix,
                &paint.brush,
                state.alpha,
                self.size(),
            )
        {
            let size = Rect::new(0.0, 0.0, image.width.into(), image.height.into());
            self.batch.add_image(image.width, image.height);
            return self.draw(state, transform.transform_rect_bbox(size), |scene| {
                scene.draw_image(image_brush(&image, ImageQuality::Low, 1.0), transform);
            });
        }
        let mut area = shape.bounding_box();
        if draw == Draw::Stroke {
            area = area.inflate(state.outline.width, state.outline.width);
        }
        let area = state.matrix.transform_rect_bbox(area);
        self.draw(state, area, |scene| {
            let brush = paint.brush.clone().multiply_alpha(state.alpha);
            let moved = paint.moved(state.matrix);
            if draw == Draw::Stroke {
                scene.stroke(&state.outline, state.matrix, &brush, moved, shape);
            } else {
                scene.fill(rule, state.matrix, &brush, moved, shape);
            }
        })
    }

    /// Finds the image of a pattern as it is now.
    fn resolve(&mut self, paint: &Paint, state: &State) -> Result<Resolved, Error> {
        let (canvas, repeats, matrix) = match paint {
            Paint::Brush { brush, turn } => {
                return Ok(Resolved {
                    brush: brush.clone(),
                    turn: *turn,
                    pattern: None,
                });
            }
            &Paint::Pattern {
                canvas,
                repeats,
                matrix,
            } => (canvas, repeats, matrix),
        };
        let Found::Image(image, shrunk) = self.find(Source::Canvas(canvas))? else {
            return Ok(Resolved {
                brush: Color::TRANSPARENT.into(),
                turn: Affine::IDENTITY,
                pattern: None,
            });
        };
        let extend = |repeats| if repeats { Extend::Repeat } else { Extend::Pad };
        let mut brush = ImageBrush::new(image).with_quality(state.quality);
        brush.sampler.x_extend = extend(repeats[0]);
        brush.sampler.y_extend = extend(repeats[1]);
        Ok(Resolved {
            brush: brush.into(),
            turn: Affine::IDENTITY,
            pattern: Some(matrix * Affine::scale_non_uniform(1.0 / shrunk[0], 1.0 / shrunk[1])),
        })
    }

    /// The pixels of an image or canvas to draw from.
    fn find(&mut self, source: Source) -> Result<Found, Error> {
        if source == Source::Canvas(self.id) {
            self.finish_batch()?;
            return Ok(self
                .previous_image()
                .map_or(Found::Nothing, |image| Found::Image(image, [1.0; 2])));
        }
        if let Some((image, shrunk)) = self.images.get(&source) {
            return Ok(Found::Image(image.clone(), *shrunk));
        }
        let (image, shrunk) = if let Source::Canvas(id) = source
            && let Some(bitmap) = self.inputs.canvas_bitmap(id)
            && !matches!(bitmap, Bitmap::Resident(_))
        {
            match bitmap {
                Bitmap::Spilled(image) => (image.clone(), [1.0; 2]),
                blank => return Ok(Found::Blank(blank.size())),
            }
        } else if let Some(data) = self.inputs.image(source) {
            let shrunk = [0, 1].map(|i| f64::from(data.size[i]) / f64::from(data.natural[i]));
            let image = self.renderer.cached_image(self.document, source, data);
            (image, shrunk)
        } else {
            return Ok(Found::Nothing);
        };
        self.images.insert(source, (image.clone(), shrunk));
        Ok(Found::Image(image, shrunk))
    }

    /// Empties the bitmap, whatever was to be drawn on it.
    fn erase(&mut self) {
        self.scene.reset();
        self.batch = Batch::default();
        self.pending = true;
    }

    fn clear(&mut self, state: &State, rect: Rect) -> Result<(), Error> {
        if rect.width() == 0.0 || rect.height() == 0.0 {
            return Ok(());
        }
        let bounds = self.bounds();
        if state.clears_bitmap(rect, bounds) {
            self.erase();
            return Ok(());
        }
        self.reserve(state, state.matrix.transform_rect_bbox(rect.abs()), true)?;
        // Erase using the rasterized rectangle's alpha, including antialiasing
        // and the current clip. Vello's Clear operator covers its whole layer.
        push_composite(&mut self.scene, Compose::DestOut, Affine::IDENTITY, &bounds);
        push_clips(&mut self.scene, state);
        let (scene, white) = (&mut self.scene, Color::WHITE);
        match within(&rect, None, state.matrix, bounds) {
            Some(path) => scene.fill(Fill::NonZero, Affine::IDENTITY, white, None, &path),
            None => scene.fill(Fill::NonZero, state.matrix, white, None, &rect),
        }
        pop_clips(&mut self.scene, state);
        self.scene.pop_layer();
        Ok(())
    }

    fn draw_image(
        &mut self,
        state: &State,
        source: Source,
        src: Rect,
        dst: Rect,
    ) -> Result<(), Error> {
        if src.is_zero_area() || dst.is_zero_area() {
            return Ok(());
        }
        let (image, shrunk) = match self.find(source)? {
            Found::Image(image, shrunk) => (image, shrunk),
            Found::Blank(size) => {
                // A transparent source can still clear destination pixels
                // under copy, source-in and other compositing operations.
                let [w, h] = size.map(f64::from);
                if state.compose != Compose::SrcOver
                    && !src.intersect(Rect::new(0., 0., w, h)).is_zero_area()
                {
                    self.draw(state, Rect::ZERO, |_| {})?;
                }
                return Ok(());
            }
            Found::Nothing => return Ok(()),
        };
        let src = Rect::new(
            src.x0 * shrunk[0],
            src.y0 * shrunk[1],
            src.x1 * shrunk[0],
            src.y1 * shrunk[1],
        );
        let scale = (dst.width() / src.width(), dst.height() / src.height());
        let map = Affine::translate((dst.x0, dst.y0))
            * Affine::scale_non_uniform(scale.0, scale.1)
            * Affine::translate((-src.x0, -src.y0));
        let viable = src.intersect(Rect::new(
            0.0,
            0.0,
            f64::from(image.width),
            f64::from(image.height),
        ));
        if !viable.is_zero_area() {
            let geometry = map.transform_rect_bbox(viable);
            let brush = image_brush(&image, state.quality, state.alpha);
            let area = state.matrix.transform_rect_bbox(geometry);
            let cut = within(&geometry, None, state.matrix, self.bounds());
            self.draw(state, area, |scene| match &cut {
                Some(path) => {
                    let map = Some(state.matrix * map);
                    scene.fill(Fill::NonZero, Affine::IDENTITY, brush, map, path);
                }
                None => scene.fill(Fill::NonZero, state.matrix, brush, Some(map), &geometry),
            })?;
        }
        Ok(())
    }

    fn text(&mut self, state: &State, stroke: bool, runs: Vec<Run>) -> Result<(), Error> {
        let runs: Vec<_> = runs
            .into_iter()
            .filter_map(|run| {
                if let Some(font) = self.inputs.font(run.font) {
                    Some((font, run.glyphs))
                } else {
                    if self
                        .renderer
                        .documents
                        .entry(self.document)
                        .or_default()
                        .missing_fonts
                        .insert(run.font)
                    {
                        eprintln!(
                            "vellium-canvas: unavailable shaped font instance {}",
                            run.font.0
                        );
                    }
                    None
                }
            })
            .collect();
        if runs.is_empty() {
            return Ok(());
        }
        let paint = self.resolve(if stroke { &state.stroke } else { &state.fill }, state)?;
        let brush = &paint.brush;
        let outline = stroke.then_some(&state.outline);
        let bounds = self.bounds();
        let Some(area) = text::bounds(&runs, state.matrix, outline, bounds) else {
            // Other compositing operations clear the destination all the same.
            if state.compose != Compose::SrcOver {
                self.draw(state, Rect::ZERO, |_| {})?;
            }
            return Ok(());
        };
        // Each mask covers only its glyphs, so that a page of many short runs
        // fits in memory and in Vello's image atlas.
        let size = [area.width() as u32, area.height() as u32];
        let matrix = Affine::translate(-area.origin().to_vec2()) * state.matrix;
        let mut scene = Scene::new();
        for group in runs.chunk_by(|a, b| a.0.color == b.0.color) {
            if group[0].0.color {
                let (matrix, alpha) = (state.matrix, state.alpha);
                text::draw(&mut scene, group, matrix, outline, brush, alpha, bounds);
                continue;
            }
            let mut coverage = Scene::new();
            let white = Brush::Solid(Color::WHITE);
            let mask = Rect::from_origin_size((0.0, 0.0), area.size());
            text::draw(&mut coverage, group, matrix, outline, &white, 1.0, mask);
            let mask = self.renderer.render(&coverage, size)?;
            let paint = match brush {
                Brush::Solid(color) => {
                    TextPaint::Solid(color.multiply_alpha(state.alpha).components)
                }
                _ => {
                    let mut layer = Scene::new();
                    let bounds = state.matrix.inverse().transform_rect_bbox(area);
                    let moved = paint.moved(matrix);
                    let brush = brush.clone().multiply_alpha(state.alpha);
                    layer.fill(Fill::NonZero, matrix, &brush, moved, &bounds);
                    TextPaint::Texture(self.renderer.render(&layer, size)?)
                }
            };
            let texture = self.inputs.colorize_text(mask, paint);
            let image = self.register_bitmap(texture);
            scene.draw_image(
                image_brush(&image, ImageQuality::Low, 1.0),
                Affine::translate(area.origin().to_vec2()),
            );
        }
        self.draw(state, area, |target| target.append(&scene, None))
    }

    fn put_pixels(
        &mut self,
        [x, y]: [i32; 2],
        [width, height]: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), Error> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        let offset = Vec2::new(f64::from(x), f64::from(y));
        let rect = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let translation = Affine::translate(offset);
        let pixels = ImageData {
            data: Blob::new(Arc::new(rgba.to_vec())),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width,
            height,
        };
        let state = State::default();
        self.clear(&state, rect + offset)?;
        self.reserve(&state, rect + offset, false)?;
        self.batch.add_image(width, height);
        self.scene
            .draw_image(image_brush(&pixels, ImageQuality::Low, 1.0), translation);
        Ok(())
    }
}

impl<I> Drop for Playback<'_, I> {
    fn drop(&mut self) {
        for override_image in self.overrides.drain(..) {
            if let Some(vello) = &mut self.renderer.vello {
                vello.unregister_texture(override_image);
            }
        }
    }
}

impl State {
    fn clears_bitmap(&self, rect: Rect, bounds: Rect) -> bool {
        if !self.clips.is_empty() || !self.invertible() || rect.is_zero_area() {
            return false;
        }
        // A transformed bounding box alone would accept a rotated clear
        // that leaves corners untouched. Test the four corners in user space.
        let inverse = self.matrix.inverse();
        let rect = rect.abs();
        [bounds.x0, bounds.x1].into_iter().all(|x| {
            [bounds.y0, bounds.y1].into_iter().all(|y| {
                let point = inverse * vello::kurbo::Point::new(x, y);
                (rect.x0..=rect.x1).contains(&point.x) && (rect.y0..=rect.y1).contains(&point.y)
            })
        })
    }

    fn invertible(&self) -> bool {
        self.matrix.determinant() != 0.0
    }
}

fn push_composite(scene: &mut Scene, compose: Compose, transform: Affine, clip: &Rect) {
    scene.push_layer(Fill::NonZero, compose, 1.0, transform, clip);
}

fn push_clips(scene: &mut Scene, state: &State) {
    for (path, rule) in &state.clips {
        scene.push_clip_layer(*rule, Affine::IDENTITY, path.as_ref());
    }
}

fn pop_clips(scene: &mut Scene, state: &State) {
    for _ in &state.clips {
        scene.pop_layer();
    }
}

/// What there is to draw of a source.
enum Found {
    /// The image, and its size along x and y as a share of that of the source.
    Image(ImageData, [f64; 2]),
    /// A canvas of this size that nothing was drawn on.
    Blank([u32; 2]),
    Nothing,
}

/// A paint with its image.
struct Resolved {
    brush: Brush,
    /// Turns a conic gradient to where it starts.
    turn: Affine,
    /// Where a pattern is.
    pattern: Option<Affine>,
}

impl Resolved {
    fn moved(&self, matrix: Affine) -> Option<Affine> {
        self.pattern
            .or_else(|| Some(centered(&self.brush, matrix)? * self.turn))
    }
}

/// Moves a gradient so that a pixel has the color of its middle. Vello takes that
/// of its corner.
fn centered(brush: &Brush, matrix: Affine) -> Option<Affine> {
    let moves = matches!(brush, Brush::Gradient(_)) && matrix.determinant() != 0.0;
    moves.then(|| matrix.inverse() * Affine::translate((-0.5, -0.5)) * matrix)
}

fn image_brush(image: &ImageData, quality: ImageQuality, alpha: f32) -> ImageBrush<&ImageData> {
    ImageBrush {
        image,
        sampler: ImageSampler::new().with_quality(quality).with_alpha(alpha),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_clear_requires_every_bitmap_corner_and_no_clip() {
        let bounds = Rect::new(0., 0., 100., 100.);
        let mut state = State {
            matrix: Affine::scale(2.),
            ..State::default()
        };
        assert!(state.clears_bitmap(Rect::new(50., 50., 0., 0.), bounds));
        assert!(!state.clears_bitmap(Rect::new(0., 0., 49.99, 50.), bounds));
        state.matrix = Affine::translate((50., 50.)) * Affine::rotate(std::f64::consts::FRAC_PI_4);
        assert!(!state.clears_bitmap(Rect::new(-50., -50., 50., 50.), bounds));
        state.matrix = Affine::IDENTITY;
        state.clips.push((Arc::new(BezPath::new()), Fill::NonZero));
        assert!(!state.clears_bitmap(bounds, bounds));
    }

    #[test]
    fn vello_runs_its_pre_fine_stages_on_the_cpu_only_on_warp() {
        use wgpu::{Backend, DeviceType};
        assert!(vello_stages_on_cpu(Backend::Dx12, DeviceType::Cpu));
        for device_type in [
            DeviceType::IntegratedGpu,
            DeviceType::DiscreteGpu,
            DeviceType::VirtualGpu,
            DeviceType::Other,
        ] {
            assert!(!vello_stages_on_cpu(Backend::Dx12, device_type));
        }
        // Lavapipe and other software Vulkan or Metal adapters keep the GPU
        // stages, so Linux and macOS rendering is unchanged.
        for backend in [Backend::Vulkan, Backend::Metal] {
            assert!(!vello_stages_on_cpu(backend, DeviceType::Cpu));
            assert!(!vello_stages_on_cpu(backend, DeviceType::DiscreteGpu));
        }
    }

    #[test]
    fn vello_uses_single_init_thread_on_gl() {
        use std::num::NonZeroUsize;
        use wgpu::Backend;
        assert_eq!(vello_init_threads(Backend::Gl, None), NonZeroUsize::new(1));
        assert_eq!(
            vello_init_threads(Backend::Gl, NonZeroUsize::new(4)),
            NonZeroUsize::new(1)
        );
        assert_eq!(vello_init_threads(Backend::Vulkan, None), None);
        assert_eq!(
            vello_init_threads(Backend::Dx12, NonZeroUsize::new(4)),
            NonZeroUsize::new(4)
        );
    }
}
