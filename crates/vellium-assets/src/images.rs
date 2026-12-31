// SPDX-License-Identifier: MIT
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use base64::Engine as _;
use percent_encoding::percent_decode_str;
use url::Url;
use vellium_types::render::{Bitmap, BitmapFormat, ImageKey};

use crate::Pack;

pub type BlobResolver = dyn Fn(&str) -> Option<(Arc<[u8]>, String)> + Send + Sync;

#[derive(Clone, Copy)]
pub struct Resources<'a> {
    pub pack: Option<&'a Pack>,
    pub document_url: &'a Url,
    pub blob_resolver: Option<&'a BlobResolver>,
}

impl std::fmt::Debug for Resources<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resources")
            .field("document_url", &self.document_url)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct Resource<'a> {
    pub mime: Cow<'a, str>,
    pub bytes: Cow<'a, [u8]>,
}

impl<'a> Resources<'a> {
    pub fn resolve(self, reference: &str) -> Option<Url> {
        self.document_url.join(reference.trim()).ok()
    }

    pub fn resolve_blob(self, url: &Url) -> Option<(Arc<[u8]>, String)> {
        self.blob_resolver?(url.as_str())
    }

    pub fn contains_packed(self, url: &Url) -> bool {
        url.origin() == self.document_url.origin()
            && url.scheme() == self.document_url.scheme()
            && percent_decode_str(url.path())
                .decode_utf8()
                .ok()
                .is_some_and(|path| {
                    self.pack
                        .is_some_and(|pack| pack.entry_mime(&path).is_some())
                })
    }

    pub fn get(self, url: &Url) -> Option<Resource<'a>> {
        if url.scheme() == "blob" {
            let (bytes, mime) = self.resolve_blob(url)?;
            return Some(Resource::from_blob(&bytes, mime));
        }
        if url.scheme() == "data" {
            let data = url.as_str().strip_prefix("data:")?.split('#').next()?;
            let (header, body) = data.split_once(',')?;
            let encoded = header.rsplit(';').next()?.eq_ignore_ascii_case("base64");
            let mime = header.split(';').next()?;
            let unescaped: Vec<_> = percent_decode_str(body).collect();
            let bytes = if encoded {
                let compact: Vec<_> = unescaped
                    .into_iter()
                    .filter(|&b| !matches!(b, b' ' | b'\r' | b'\n' | b'\t' | 0x0c))
                    .collect();
                let engine = base64::engine::GeneralPurpose::new(
                    &base64::alphabet::STANDARD,
                    base64::engine::GeneralPurposeConfig::new()
                        .with_decode_allow_trailing_bits(true)
                        .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
                );
                engine.decode(compact).ok()?
            } else {
                unescaped
            };
            return Some(Resource {
                mime: Cow::Owned(mime.to_ascii_lowercase()),
                bytes: Cow::Owned(bytes),
            });
        }
        if url.origin() != self.document_url.origin() || url.scheme() != self.document_url.scheme()
        {
            return None;
        }
        let path = percent_decode_str(url.path()).decode_utf8().ok()?;
        let asset = self.pack?.entry(&path)?;
        Some(Resource {
            mime: Cow::Borrowed(asset.mime),
            bytes: Cow::Owned(asset.bytes.into()),
        })
    }
}

impl Resource<'_> {
    pub fn from_blob(bytes: &[u8], mime: String) -> Self {
        Self {
            mime: Cow::Owned(mime),
            bytes: Cow::Owned(bytes.to_vec()),
        }
    }

    /// Decode one static frame. The renderer receives top-down premultiplied sRGB.
    pub fn decode_image(&self) -> Option<Bitmap> {
        let ([width, height], pixels) = if is_svg(&self.mime) {
            return rasterize_svg(
                &self.bytes,
                natural_size(svg_metadata(&self.bytes)?),
                [1.0; 2],
            );
        } else if crate::avif::is_avif(&self.mime, &self.bytes) {
            let decoded = crate::avif::decode(&self.bytes)?;
            let mut pixels = decoded.pixels;
            premultiply_rgba(&mut pixels);
            ([decoded.width, decoded.height], pixels)
        } else {
            let image = image::ImageReader::new(Cursor::new(self.bytes.as_ref()))
                .with_guessed_format()
                .ok()?
                .decode()
                .ok()?
                .into_rgba8();
            let size = [image.width(), image.height()];
            let mut pixels = image.into_raw();
            premultiply_rgba(&mut pixels);
            (size, pixels)
        };
        Some(Bitmap {
            size: [width, height],
            stride: width.checked_mul(4)?,
            format: BitmapFormat::Rgba8SrgbPremultiplied,
            pixels: pixels.into(),
        })
    }
}

/// Draws an SVG image with `scale` pixels for each one of its natural size.
fn rasterize_svg(bytes: &[u8], natural: [u32; 2], scale: [f64; 2]) -> Option<Bitmap> {
    let options = resvg::usvg::Options {
        fontdb: crate::svg_fonts::for_image(bytes),
        ..svg_options()
    };
    let tree = match std::str::from_utf8(bytes) {
        Ok(xml) => crate::svg_limits::parse(xml, &options)?,
        // It is compressed.
        Err(_) => resvg::usvg::Tree::from_data(bytes, &options).ok()?,
    };
    let side = |i: usize| (f64::from(natural[i]) * scale[i]).round() as u32;
    let [width, height] = [side(0), side(1)];
    // Match the default image decoder's allocation limit.
    if u64::from(width) * u64::from(height) * 4 > 512 * 1024 * 1024 {
        return None;
    }
    // One with only a viewBox has another natural size than that. A natural
    // size is whole, which leaves the rest of the last pixel empty.
    let own = [tree.size().width(), tree.size().height()];
    let fill = |i: usize| {
        let natural = natural[i] as f32;
        let fits = (natural - own[i]).abs() < 1.0;
        scale[i] as f32 * if fits { 1.0 } else { natural / own[i] }
    };
    let transform = resvg::tiny_skia::Transform::from_scale(fill(0), fill(1));
    let mut image = resvg::tiny_skia::Pixmap::new(width, height)?;
    crate::svg_limits::or_nothing(|| {
        resvg::render(&tree, transform, &mut image.as_mut());
        Some(())
    })?;
    Some(Bitmap {
        size: [width, height],
        stride: width.checked_mul(4)?,
        format: BitmapFormat::Rgba8SrgbPremultiplied,
        pixels: image.take().into(),
    })
}

/// The same SVG image with another size, which leaves it to its viewBox and
/// `preserveAspectRatio` how to fill that. None for one without a viewBox.
fn resize_svg(bytes: &[u8], [width, height]: [f64; 2]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let xml = roxmltree::Document::parse(text).ok()?;
    let root = xml.root_element();
    root.attribute("viewBox")?;
    let tag = root.range().start;
    let name = text[tag..].find(|c: char| c.is_whitespace() || c == '>' || c == '/')?;
    let mut resized = text.to_owned();
    let mut sides: Vec<_> = root
        .attributes()
        .filter(|attribute| {
            attribute.namespace().is_none() && matches!(attribute.name(), "width" | "height")
        })
        .map(|attribute| attribute.range())
        .collect();
    sides.sort_unstable_by_key(|range| std::cmp::Reverse(range.start));
    for range in sides {
        resized.replace_range(range, "");
    }
    let size = format!(r#" width="{width}" height="{height}""#);
    resized.insert_str(tag + name, &size);
    Some(resized.into_bytes())
}

fn is_svg(mime: &str) -> bool {
    mime.split(';')
        .next()
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("image/svg+xml"))
}

/// Normalize straight-alpha, eight-bit sRGB pixels for the render queue.
pub fn premultiply_rgba(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
}

/// Resolve SVG sources inside the pack or as data, without a filesystem fallback.
pub fn svg_options() -> resvg::usvg::Options<'static> {
    resvg::usvg::Options {
        // CSS's initial font size. usvg starts from 12.
        font_size: 16.0,
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_data: resvg::usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IntrinsicSize {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub ratio: Option<f32>,
}

impl IntrinsicSize {
    pub fn dimensions(width: f32, height: f32) -> Self {
        Self {
            width: Some(width),
            height: Some(height),
            ratio: (width > 0.0 && height > 0.0).then(|| width / height),
        }
    }

    /// Resolve missing natural dimensions against the default object size.
    pub fn default_object_size(self) -> [f32; 2] {
        let ratio = self.ratio.filter(|ratio| ratio.is_finite() && *ratio > 0.0);
        match (self.width, self.height, ratio) {
            (Some(width), Some(height), _) => [width, height],
            (Some(width), None, Some(ratio)) => [width, width / ratio],
            (None, Some(height), Some(ratio)) => [height * ratio, height],
            (None, None, Some(ratio)) if ratio > 2.0 => [300.0, 300.0 / ratio],
            (None, None, Some(ratio)) => [150.0 * ratio, 150.0],
            (width, height, _) => [width.unwrap_or(300.0), height.unwrap_or(150.0)],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Image {
    pub key: ImageKey,
    pub intrinsic: IntrinsicSize,
}

#[derive(Clone, Debug)]
pub struct DecodedImage {
    intrinsic: IntrinsicSize,
    natural_size: [u32; 2],
    pub bitmap: Bitmap,
    svg: Option<Arc<[u8]>>,
}

/// What an SVG image is drawn from.
#[derive(Clone, Debug)]
enum Drawing {
    File(Arc<[u8]>),
    /// Of an SVG in the page.
    Part(Arc<crate::svg::Part>),
}

impl Drawing {
    fn rasterize(&self, natural: [u32; 2], scale: [f64; 2]) -> Option<Bitmap> {
        let part = match self {
            Self::File(svg) => return rasterize_svg(svg, natural, scale),
            Self::Part(part) => part,
        };
        let size = [0, 1].map(|i| (f64::from(natural[i]) * scale[i]).round() as u32);
        let image = part.draw(size, scale)?;
        Some(Bitmap {
            size,
            stride: size[0].checked_mul(4)?,
            format: BitmapFormat::Rgba8SrgbPremultiplied,
            pixels: image.take().into(),
        })
    }
}

/// An SVG image, which can be drawn sharp at any size.
#[derive(Debug)]
struct Vector {
    svg: Drawing,
    natural_size: [u32; 2],
    /// Its bitmaps at other sizes, for canvases.
    sizes: Vec<SizedImage>,
    /// The one that pages draw it from.
    page: Option<SizedImage>,
    /// See [`ImageCatalog::luminance`].
    bright: bool,
}

impl Vector {
    fn new(svg: Drawing, natural_size: [u32; 2]) -> Self {
        Self {
            svg,
            natural_size,
            sizes: Vec::new(),
            page: None,
            bright: false,
        }
    }

    fn on_page(&self, scale: [f64; 2]) -> PageImage {
        PageImage {
            svg: self.svg.clone(),
            natural: self.natural_size,
            scale,
            bright: self.bright,
        }
    }

    /// The nearest scale to `wanted` that gives whole pixels, and not too many.
    fn whole(&self, wanted: [f64; 2]) -> Option<[f64; 2]> {
        let natural = self.natural_size.map(f64::from);
        let size = [natural[0] * wanted[0], natural[1] * wanted[1]];
        if !size.iter().all(|side| side.is_finite() && *side > 0.0) {
            return None;
        }
        let limit = (MAX_VECTOR_PIXELS / (size[0] * size[1])).sqrt();
        let limit = limit.min(MAX_VECTOR_SIDE / size[0].max(size[1])).min(1.0);
        let side = |i: usize| (size[i] * limit).round().max(1.0) / natural[i];
        Some([side(0), side(1)])
    }
}

/// An SVG image at the size that a page wants, which any thread can draw.
#[derive(Clone, Debug)]
pub struct PageImage {
    svg: Drawing,
    natural: [u32; 2],
    scale: [f64; 2],
    bright: bool,
}

impl PageImage {
    pub fn draw(&self) -> Option<Bitmap> {
        let bitmap = self.rasterize()?;
        Some(if self.bright {
            luminance(&bitmap)
        } else {
            bitmap
        })
    }

    fn rasterize(&self) -> Option<Bitmap> {
        let [x, y] = self.scale;
        let size = [
            f64::from(self.natural[0]) * x,
            f64::from(self.natural[1]) * y,
        ];
        // A canvas always stretches the image. A page does not.
        if (x / y - 1.0).abs() > 0.01
            && let Drawing::File(svg) = &self.svg
            && let Some(svg) = resize_svg(svg, size)
        {
            return rasterize_svg(&svg, size.map(|side| side.round() as u32), [1.0; 2]);
        }
        self.svg.rasterize(self.natural, self.scale)
    }
}

/// The bitmap to draw an image with, and its pixels for each one of the
/// image's natural size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SizedImage {
    pub key: ImageKey,
    pub scale: [f64; 2],
}

/// The most pixels of an SVG image drawn at another size than its own.
const MAX_VECTOR_PIXELS: f64 = (32 * 1024 * 1024) as f64;
const MAX_VECTOR_SIDE: f64 = 8192.0;

impl DecodedImage {
    pub fn decode(resource: Resource<'_>) -> Option<Self> {
        let bitmap = resource.decode_image()?;
        let svg = is_svg(&resource.mime).then(|| Arc::from(resource.bytes.as_ref()));
        let (intrinsic, natural_size) = if is_svg(&resource.mime) {
            let intrinsic = svg_metadata(&resource.bytes)?;
            (intrinsic, natural_size(intrinsic))
        } else {
            (
                IntrinsicSize::dimensions(bitmap.size[0] as f32, bitmap.size[1] as f32),
                bitmap.size,
            )
        };
        Some(Self {
            intrinsic,
            natural_size,
            bitmap,
            svg,
        })
    }
}

/// A PNG file of a bitmap.
fn png(bitmap: &Bitmap) -> Option<Vec<u8>> {
    let mut pixels = bitmap.pixels.to_vec();
    if bitmap.format == BitmapFormat::Rgba8SrgbPremultiplied {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]).max(1);
            for channel in &mut pixel[..3] {
                *channel = (u32::from(*channel) * 255 / alpha).min(255) as u8;
            }
        }
    }
    let [width, height] = bitmap.size;
    let mut file = Cursor::new(Vec::new());
    image::RgbaImage::from_raw(width, height, pixels)?
        .write_to(&mut file, image::ImageFormat::Png)
        .ok()?;
    Some(file.into_inner())
}

/// Black that covers as much as each pixel is bright.
fn luminance(bitmap: &Bitmap) -> Bitmap {
    let mut pixels = bitmap.pixels.to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let [r, g, b, _] = pixel.map(f32::from);
        let light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        *pixel = [0, 0, 0, light.round() as u8];
    }
    Bitmap {
        pixels: pixels.into(),
        ..bitmap.clone()
    }
}

fn natural_size(intrinsic: IntrinsicSize) -> [u32; 2] {
    let size = intrinsic.default_object_size();
    size.map(|side| side.round() as u32)
}

fn svg_metadata(bytes: &[u8]) -> Option<IntrinsicSize> {
    let xml = roxmltree::Document::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    let root = xml.root_element();
    if root.tag_name().name() != "svg"
        || root.tag_name().namespace() != Some("http://www.w3.org/2000/svg")
    {
        return None;
    }
    Some(svg_intrinsic(
        root.attribute("width"),
        root.attribute("height"),
        root.attribute("viewBox"),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementImage {
    Pending,
    Finished(Option<[u32; 2]>),
}

/// Metadata is cached by resolved URL for the lifetime of a packed document.
#[derive(Debug, Default)]
pub struct ImageCatalog {
    images: HashMap<Url, Option<Image>>,
    /// The URL of each key. None for another size of an image.
    urls: Vec<Option<Url>>,
    elements: HashMap<Url, ElementImage>,
    bitmaps: HashMap<ImageKey, Bitmap>,
    vectors: HashMap<ImageKey, Vector>,
    /// The images that others give in [`Self::luminance`], and back.
    bright: HashMap<ImageKey, ImageKey>,
    bright_of: HashMap<ImageKey, ImageKey>,
    /// The files of blob images, whose URLs are often revoked once they load.
    blobs: HashMap<Url, (Arc<[u8]>, String)>,
    /// Images as data URLs, for the SVGs that they are in.
    inlined: HashMap<Url, Option<Arc<str>>>,
    /// Parts of other SVG files by their URLs with fragments.
    parts: HashMap<Url, Option<Arc<str>>>,
    /// What only a request can give.
    wanted: Vec<Url>,
}

fn sized_key(urls: &mut Vec<Option<Url>>) -> ImageKey {
    urls.push(None);
    ImageKey(urls.len() as u64)
}

impl ImageCatalog {
    pub fn find(&mut self, resources: Resources<'_>, url: &Url) -> Option<Image> {
        if let Some(image) = self.images.get(url) {
            return *image;
        }
        let image = resources.get(url).and_then(|resource| {
            let mut vector = None;
            let intrinsic = if is_svg(&resource.mime) {
                let intrinsic = svg_metadata(&resource.bytes)?;
                let svg = Arc::from(resource.bytes.as_ref());
                vector = Some(Vector::new(Drawing::File(svg), natural_size(intrinsic)));
                intrinsic
            } else if crate::avif::is_avif(&resource.mime, &resource.bytes) {
                let [width, height] = crate::avif::dimensions(&resource.bytes)?;
                IntrinsicSize::dimensions(width as f32, height as f32)
            } else {
                let reader = image::ImageReader::new(Cursor::new(resource.bytes))
                    .with_guessed_format()
                    .ok()?;
                let (width, height) = reader.into_dimensions().ok()?;
                IntrinsicSize::dimensions(width as f32, height as f32)
            };
            self.urls.push(Some(url.clone()));
            let key = ImageKey(self.urls.len() as u64);
            if let Some(vector) = vector {
                self.vectors.insert(key, vector);
            }
            Some(Image { key, intrinsic })
        });
        self.images.insert(url.clone(), image);
        image
    }

    /// Whether an image has loaded or never will. Asks for it if not.
    fn is_settled(&mut self, resources: Resources<'_>, url: &Url) -> bool {
        match self.element_state(url) {
            Some(ElementImage::Finished(_)) => true,
            Some(ElementImage::Pending) => false,
            None if self.find(resources, url).is_some() => true,
            None => {
                // It is not known to be missing yet.
                self.images.remove(url);
                self.wanted.push(url.clone());
                false
            }
        }
    }

    /// The images to load for the SVGs of the page.
    pub fn take_wanted(&mut self) -> Vec<Url> {
        std::mem::take(&mut self.wanted)
    }

    /// An image as a data URL, or nothing until it has loaded.
    pub fn inline(&mut self, resources: Resources<'_>, url: &Url) -> Option<Arc<str>> {
        if let Some(known) = self.inlined.get(url) {
            return known.clone();
        }
        if !self.is_settled(resources, url) {
            return None;
        }
        let key = self.images.get(url).copied().flatten()?.key;
        let vector = self.vectors.get(&key).map(|vector| &vector.svg);
        let file = match vector {
            Some(Drawing::File(svg)) => Some(("image/svg+xml", svg.to_vec())),
            _ => {
                let own = resources
                    .get(url)
                    .map(|resource| resource.bytes.into_owned());
                let known = own.and_then(|bytes| {
                    let format = image::guess_format(&bytes).ok()?;
                    Some((format.to_mime_type(), bytes))
                });
                known.or_else(|| Some(("image/png", png(&self.bitmap(key, resources)?)?)))
            }
        };
        let url = url.clone();
        let inlined = file.map(|(mime, bytes)| {
            let engine = base64::engine::general_purpose::STANDARD;
            Arc::from(format!("data:{mime};base64,{}", engine.encode(bytes)))
        });
        self.inlined.insert(url, inlined.clone());
        inlined
    }

    /// The element of another SVG file that a URL names, with what it refers to
    /// in there, and the id it has in that. Nothing until the file has loaded.
    pub fn part_of_file(
        &mut self,
        resources: Resources<'_>,
        url: &Url,
    ) -> Option<(Arc<str>, String)> {
        let id = url.fragment()?;
        let id = percent_decode_str(id).decode_utf8().ok()?.into_owned();
        let mut file = url.clone();
        file.set_fragment(None);
        if !self.is_settled(resources, &file) {
            return None;
        }
        let key = self.images.get(&file).copied().flatten()?.key;
        let prefix = format!("file{}-", key.0);
        let part = match self.parts.get(url) {
            Some(known) => known.clone(),
            None => {
                let part = match &self.vectors.get(&key)?.svg {
                    Drawing::File(svg) => crate::svg::svg_part(svg, &id, &prefix),
                    Drawing::Part(_) => None,
                };
                let part = part.map(Arc::from);
                self.parts.insert(url.clone(), part.clone());
                part
            }
        };
        Some((part?, format!("{prefix}{id}")))
    }

    /// Takes a part of an SVG in the page as an image, until
    /// [`Self::drop_part`].
    pub(crate) fn add_part(&mut self, part: crate::svg::Part, size: [u32; 2]) -> ImageKey {
        let key = sized_key(&mut self.urls);
        let vector = Vector::new(Drawing::Part(Arc::new(part)), size);
        self.vectors.insert(key, vector);
        key
    }

    /// Whether an image is a part of an SVG in the page.
    pub fn is_part(&self, key: ImageKey) -> bool {
        let vector = self.vectors.get(&key);
        vector.is_some_and(|vector| matches!(vector.svg, Drawing::Part(_)))
    }

    /// Forgets a part of an SVG, and returns the key of its bitmap at another size.
    pub fn drop_part(&mut self, key: ImageKey) -> Option<ImageKey> {
        self.bitmaps.remove(&key);
        let vector = self.vectors.remove(&key)?;
        vector.page.map(|page| page.key)
    }

    /// The natural size of an image that [`Self::find`] gave.
    pub fn intrinsic(&self, key: ImageKey) -> Option<IntrinsicSize> {
        let key = self.bright_of.get(&key).copied().unwrap_or(key);
        let image = self.images.get(self.url(key)?)?;
        image.map(|image| image.intrinsic)
    }

    /// An image that covers as much as this one is bright.
    pub fn luminance(&mut self, key: ImageKey) -> ImageKey {
        if let Some(&bright) = self.bright.get(&key) {
            return bright;
        }
        let bright = sized_key(&mut self.urls);
        if let Some(vector) = self.vectors.get(&key) {
            let vector = Vector {
                bright: true,
                ..Vector::new(vector.svg.clone(), vector.natural_size)
            };
            self.vectors.insert(bright, vector);
        }
        self.bright.insert(key, bright);
        self.bright_of.insert(bright, key);
        bright
    }

    pub fn url(&self, key: ImageKey) -> Option<&Url> {
        let index = usize::try_from(key.0.checked_sub(1)?).ok()?;
        self.urls.get(index)?.as_ref()
    }

    pub fn element_state(&self, url: &Url) -> Option<ElementImage> {
        self.elements.get(url).copied()
    }

    pub fn decoded_element_key(&self, url: &Url) -> Option<ImageKey> {
        if !matches!(
            self.element_state(url),
            Some(ElementImage::Finished(Some(_)))
        ) {
            return None;
        }
        self.images.get(url)?.map(|image| image.key)
    }

    pub fn begin_element(&mut self, url: Url) {
        self.elements.insert(url, ElementImage::Pending);
    }

    pub fn finish_element(&mut self, url: Url, image: Option<DecodedImage>) -> Option<[u32; 2]> {
        let size = image.map(|decoded| {
            let key = if let Some(Some(image)) = self.images.get(&url) {
                image.key
            } else {
                self.urls.push(Some(url.clone()));
                ImageKey(self.urls.len() as u64)
            };
            let size = decoded.natural_size;
            if let Some(svg) = decoded.svg {
                self.vectors
                    .insert(key, Vector::new(Drawing::File(svg), size));
            }
            self.bitmaps.insert(key, decoded.bitmap);
            self.images.insert(
                url.clone(),
                Some(Image {
                    key,
                    intrinsic: decoded.intrinsic,
                }),
            );
            size
        });
        if size.is_none() {
            self.images.insert(url.clone(), None);
        }
        self.elements.insert(url, ElementImage::Finished(size));
        size
    }

    pub fn keep_blob(&mut self, url: Url, bytes: Arc<[u8]>, mime: String) {
        self.blobs.insert(url, (bytes, mime));
    }

    /// The bitmap of an image, decoded again if it is uploaded already.
    /// Nothing for one that takes another request.
    pub fn bitmap(&self, key: ImageKey, resources: Resources<'_>) -> Option<Bitmap> {
        if let Some(&source) = self.bright_of.get(&key) {
            return Some(luminance(&self.bitmap(source, resources)?));
        }
        if let Some(bitmap) = self.bitmaps.get(&key) {
            return Some(bitmap.clone());
        }
        if let Some(vector) = self.vectors.get(&key) {
            return vector.svg.rasterize(vector.natural_size, [1.0; 2]);
        }
        for vector in self.vectors.values() {
            let natural = vector.natural_size;
            if let Some(sized) = vector.page.filter(|sized| sized.key == key) {
                return vector.on_page(sized.scale).draw();
            }
            if let Some(sized) = vector.sizes.iter().find(|sized| sized.key == key) {
                return vector.svg.rasterize(natural, sized.scale);
            }
        }
        let url = self.url(key)?;
        match self.blobs.get(url) {
            Some((bytes, mime)) => Resource::from_blob(bytes, mime.clone()).decode_image(),
            None => resources.get(url)?.decode_image(),
        }
    }

    /// Whether [`Self::bitmap`] can give the bitmap of an image that is uploaded
    /// already.
    pub fn can_decode_again(&self, key: ImageKey, resources: Resources<'_>) -> bool {
        self.vectors.contains_key(&key)
            || self.url(key).is_some_and(|url| {
                url.scheme() == "data"
                    || self.blobs.contains_key(url)
                    || resources.contains_packed(url)
            })
    }

    /// The bitmap of its own that a page draws an SVG image from, which it
    /// takes anew the next time.
    pub fn drop_page_image(&mut self, key: ImageKey) -> Option<ImageKey> {
        let page = self.vectors.get_mut(&key)?.page.take()?;
        Some(page.key)
    }

    /// The loaded images whose bitmaps are gone and take another request.
    pub fn remote(&self, resources: Resources<'_>) -> Vec<Url> {
        let loaded = self.elements.iter().filter(|(url, state)| {
            matches!(state, ElementImage::Finished(Some(_)))
                && !self.blobs.contains_key(*url)
                && resources.get(url).is_none()
        });
        loaded
            .filter(|(url, _)| {
                let image = self.images.get(*url).copied().flatten();
                image.is_some_and(|image| {
                    !self.bitmaps.contains_key(&image.key) && !self.vectors.contains_key(&image.key)
                })
            })
            .map(|(url, _)| url.clone())
            .collect()
    }

    /// Takes the bitmap of an image that loaded before, under a new key, as a
    /// key names one bitmap for good.
    pub fn renew(&mut self, url: Url, decoded: DecodedImage) {
        self.urls.push(Some(url.clone()));
        let key = ImageKey(self.urls.len() as u64);
        if let Some(svg) = decoded.svg {
            let vector = Vector::new(Drawing::File(svg), decoded.natural_size);
            self.vectors.insert(key, vector);
        }
        self.bitmaps.insert(key, decoded.bitmap);
        let intrinsic = decoded.intrinsic;
        self.images.insert(url, Some(Image { key, intrinsic }));
    }

    /// The image to draw on a canvas where one unit of its natural size takes
    /// `scale` pixels. An SVG image gets a bitmap of that size, under a key of
    /// its own.
    pub fn at_scale(&mut self, key: ImageKey, scale: [f64; 2]) -> SizedImage {
        let own = SizedImage {
            key,
            scale: [1.0; 2],
        };
        let Some(vector) = self.vectors.get_mut(&key) else {
            return own;
        };
        let Some(scale) = vector.whole(scale).filter(|scale| *scale != own.scale) else {
            return own;
        };
        if let Some(known) = vector.sizes.iter().find(|sized| sized.scale == scale) {
            return *known;
        }
        let sized = SizedImage {
            key: sized_key(&mut self.urls),
            scale,
        };
        vector.sizes.push(sized);
        sized
    }

    /// Forgets the sizes that canvases drew SVG images at before, of those
    /// that have one in `used`.
    pub fn drop_other_sizes(&mut self, used: &[ImageKey]) -> Vec<ImageKey> {
        let mut dropped = Vec::new();
        for vector in self.vectors.values_mut() {
            if vector.sizes.iter().any(|sized| used.contains(&sized.key)) {
                let unused = |sized: &mut SizedImage| !used.contains(&sized.key);
                dropped.extend(vector.sizes.extract_if(.., unused).map(|sized| sized.key));
            }
        }
        dropped
    }

    /// The natural size of an SVG image.
    pub fn vector_size(&self, key: ImageKey) -> Option<[u32; 2]> {
        Some(self.vectors.get(&key)?.natural_size)
    }

    /// What to draw an SVG image from that a page shows with `scale` pixels for
    /// each one of its natural size, if the last bitmap does not do. One that is larger than the
    /// page needs stays until it has twice the size, unless `shrink` is set.
    pub fn page_image(&self, key: ImageKey, scale: [f64; 2], shrink: bool) -> Option<PageImage> {
        let vector = self.vectors.get(&key)?;
        let scale = vector.whole(scale)?;
        let last = vector.page;
        let enough = last.map_or(scale == [1.0; 2], |last| {
            let times = [last.scale[0] / scale[0], last.scale[1] / scale[1]];
            let fits = times.iter().all(|times| *times >= 1.0);
            last.scale == scale || !shrink && fits && times.iter().any(|times| *times < 2.0)
        });
        (!enough).then(|| vector.on_page(scale))
    }

    /// Whether the bitmap that pages draw an SVG image from has `scale` pixels
    /// for each one of its natural size.
    pub fn covers(&self, key: ImageKey, scale: [f64; 2]) -> bool {
        let page = self.vectors.get(&key).and_then(|vector| vector.page);
        let has = page.map_or([1.0; 2], |page| page.scale);
        // A bitmap has whole pixels.
        has.iter()
            .zip(scale)
            .all(|(has, wanted)| has * 1.1 >= wanted)
    }

    /// Has pages draw an SVG image from this bitmap of it. Returns its key and
    /// that of the last.
    pub fn set_page_image(
        &mut self,
        key: ImageKey,
        image: &PageImage,
    ) -> Option<(ImageKey, Option<ImageKey>)> {
        let vector = self.vectors.get_mut(&key)?;
        let sized = SizedImage {
            key: sized_key(&mut self.urls),
            scale: image.scale,
        };
        let last = vector.page.replace(sized);
        Some((sized.key, last.map(|last| last.key)))
    }

    /// Pages take new bitmaps for the sizes they draw SVG images at.
    pub fn restart(&mut self) {
        for vector in self.vectors.values_mut() {
            vector.page = None;
        }
    }

    pub fn did_upload(&mut self, key: ImageKey) {
        self.bitmaps.remove(&key);
    }
}

pub fn svg_intrinsic(
    width: Option<&str>,
    height: Option<&str>,
    view_box: Option<&str>,
) -> IntrinsicSize {
    fn length(value: &str) -> Option<f32> {
        let value = value.trim();
        let split = value
            .find(|c: char| !matches!(c, '0'..='9' | '+' | '-' | '.' | 'e' | 'E'))
            .unwrap_or(value.len());
        let (number, unit) = value.split_at(split);
        let pixels = match unit {
            "" | "px" => 1.0,
            "in" => 96.0,
            "cm" => 96.0 / 2.54,
            "mm" => 96.0 / 25.4,
            "q" | "Q" => 96.0 / 101.6,
            "pt" => 96.0 / 72.0,
            "pc" => 16.0,
            _ => return None,
        };
        let size = number.parse::<f32>().ok()? * pixels;
        (size.is_finite() && size >= 0.0).then_some(size)
    }
    let (width, height) = (width.and_then(length), height.and_then(length));
    let ratio = match (width, height) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
        _ => view_box.and_then(|view_box| {
            let values: Vec<_> = view_box
                .split(|c: char| c == ',' || c.is_ascii_whitespace())
                .filter(|part| !part.is_empty())
                .collect();
            let [x, y, width, height] = values.as_slice() else {
                return None;
            };
            let [x, y, w, h] = [
                x.parse::<f32>().ok()?,
                y.parse().ok()?,
                width.parse().ok()?,
                height.parse().ok()?,
            ];
            (x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0)
                .then(|| w / h)
        }),
    };
    IntrinsicSize {
        width,
        height,
        ratio,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_data_png_and_viewbox_only_svg() {
        let url = Url::parse("https://app.test/index.html").unwrap();
        let resources = Resources {
            pack: None,
            blob_resolver: None,
            document_url: &url,
        };
        let png = resources.resolve("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aPIcAAAAASUVORK5CYII=").unwrap();
        let svg = resources.resolve("data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A//www.w3.org/2000/svg%22%20viewBox%3D%220%200%20120%2040%22/%3E").unwrap();
        let mut images = ImageCatalog::default();
        assert_eq!(
            images.find(resources, &png).unwrap().intrinsic,
            IntrinsicSize::dimensions(1.0, 1.0)
        );
        let svg_image = images.find(resources, &svg).unwrap();
        assert_eq!(
            svg_image.intrinsic,
            IntrinsicSize {
                width: None,
                height: None,
                ratio: Some(3.0)
            }
        );
        assert_eq!(images.find(resources, &svg), Some(svg_image));
        assert_eq!(images.url(svg_image.key), Some(&svg));
    }
}

#[cfg(test)]
mod bitmap_tests {
    use super::*;
    use image::ImageEncoder;

    #[test]
    fn an_image_can_cover_as_much_as_it_is_bright() {
        let url = Url::parse("https://app.test/index.html").unwrap();
        let resources = Resources {
            pack: None,
            blob_resolver: None,
            document_url: &url,
        };
        let svg = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='4' height='2'%3E\
                   %3Crect width='2' height='2' fill='red'/%3E\
                   %3Crect x='2' width='2' height='2' fill='white' opacity='.5'/%3E%3C/svg%3E";
        let svg = resources.resolve(svg).unwrap();
        let mut images = ImageCatalog::default();
        let own = images.find(resources, &svg).unwrap();
        let bright = images.luminance(own.key);
        assert_ne!(bright, own.key);
        assert_eq!(images.luminance(own.key), bright);
        assert_eq!(images.intrinsic(bright), Some(own.intrinsic));
        let covers = |bitmap: Bitmap, x: usize| {
            let pixel = bitmap.pixels.as_chunks::<4>().0[x];
            assert_eq!(pixel[..3], [0; 3]);
            pixel[3]
        };
        let bitmap = images.bitmap(bright, resources).unwrap();
        assert_eq!(covers(bitmap.clone(), 0), 54);
        assert!(covers(bitmap, 3).abs_diff(128) <= 1);
        let large = images.page_image(bright, [2.0; 2], false).unwrap();
        let bitmap = large.draw().unwrap();
        assert_eq!((bitmap.size, covers(bitmap, 1)), ([8, 4], 54));
    }

    #[test]
    fn decodes_first_png_frame_to_premultiplied_srgb() {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[128, 64, 0, 128], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let image = Resource {
            mime: "image/png".into(),
            bytes: bytes.into(),
        }
        .decode_image()
        .unwrap();
        assert_eq!(image.size, [1, 1]);
        assert_eq!(image.stride, 4);
        assert_eq!(image.format, BitmapFormat::Rgba8SrgbPremultiplied);
        assert_eq!(image.pixels.as_ref(), &[64, 32, 0, 128]);
    }
}

#[cfg(test)]
mod svg_text_tests {
    use super::*;

    const FONT: &[u8] = include_bytes!(
        "../../../tests/reftests/cases/r1/_assets/fonts/LiberationSans-Regular.woff2"
    );

    fn inked(style: &str, family: &str) -> usize {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><style>{style}</style>
            <text y="16" font-size="16" font-family="{family}">Wide</text></svg>"#
        );
        let image = Resource::from_blob(svg.as_bytes(), "image/svg+xml".into())
            .decode_image()
            .unwrap();
        image
            .pixels
            .iter()
            .skip(3)
            .step_by(4)
            .filter(|&&alpha| alpha > 0)
            .count()
    }

    #[test]
    fn an_svg_image_draws_text_in_the_font_it_embeds() {
        let data = base64::engine::general_purpose::STANDARD.encode(FONT);
        let rule = format!(
            "@font-face {{ font-family: \"Own Face\"; src: url(\"data:font/woff2;base64,{data}\") format(\"woff2\"); }}"
        );
        assert!(inked(&rule, "Own Face") > 100);
        let svg = format!("<svg><style>{rule}</style><text>a</text></svg>");
        let fonts = crate::svg_fonts::for_image(svg.as_bytes());
        assert_eq!(fonts.faces().next().unwrap().families[0].0, "Own Face");
    }
}

#[cfg(test)]
mod avif_tests {
    use super::*;

    const LOSSLESS: &[u8] = include_bytes!("../tests/fixtures/avif/lossless444.avif");
    const ORIENTED: &[u8] = include_bytes!("../tests/fixtures/avif/oriented.avif");
    const ALPHA: &[u8] = include_bytes!("../tests/fixtures/avif/alpha.avif");
    const PREMULTIPLIED: &[u8] = include_bytes!("../tests/fixtures/avif/premultiplied.avif");
    const ANIMATED: &[u8] = include_bytes!("../tests/fixtures/avif/anim.avif");

    fn data_uri(bytes: &[u8]) -> Url {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        Url::parse(&format!("data:image/avif;base64,{encoded}")).unwrap()
    }

    fn resources(url: &Url) -> Resources<'_> {
        Resources {
            pack: None,
            document_url: url,
            blob_resolver: None,
        }
    }

    fn decode(bytes: &[u8]) -> Option<Bitmap> {
        let url = data_uri(bytes);
        resources(&url).get(&url)?.decode_image()
    }

    #[test]
    fn decodes_avif_data_uris_to_premultiplied_srgb() {
        let bitmap = decode(LOSSLESS).expect("decode the lossless AVIF");
        assert_eq!(bitmap.size, [64, 48]);
        assert_eq!(bitmap.stride, 64 * 4);
        assert_eq!(bitmap.format, BitmapFormat::Rgba8SrgbPremultiplied);
        assert_eq!(&bitmap.pixels[..4], &[225, 29, 72, 255]);
    }

    #[test]
    fn reports_the_displayed_size_of_an_oriented_avif() {
        let url = data_uri(ORIENTED);
        let mut catalog = ImageCatalog::default();
        let image = catalog.find(resources(&url), &url).expect("intrinsic size");
        assert_eq!(image.intrinsic.width, Some(48.0));
        assert_eq!(image.intrinsic.height, Some(64.0));
        assert_eq!(image.intrinsic.ratio, Some(0.75));

        let bitmap = decode(ORIENTED).expect("decode the oriented AVIF");
        assert_eq!(bitmap.size, [48, 64]);
        assert_eq!(&bitmap.pixels[..4], &[248, 250, 252, 255]);
    }

    #[test]
    fn decodes_alpha_and_rejects_premultiplied_alpha() {
        let bitmap = decode(ALPHA).expect("decode the alpha AVIF");
        assert_eq!(&bitmap.pixels[..4], &[113, 15, 36, 128]);
        assert!(decode(PREMULTIPLIED).is_none());
    }

    #[test]
    fn decodes_the_first_frame_of_an_animated_avif() {
        let bitmap = decode(ANIMATED).expect("decode the first animation frame");
        assert_eq!(bitmap.size, [64, 48]);
        assert_eq!(&bitmap.pixels[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn detects_avif_by_compatible_brand_without_a_mime() {
        let mut bytes = LOSSLESS.to_vec();
        bytes[8..12].copy_from_slice(b"mif1");
        assert!(crate::avif::is_avif("application/octet-stream", &bytes));
        assert!(crate::avif::is_avif("image/avif;charset=binary", LOSSLESS));
        assert!(!crate::avif::is_avif("image/png", b"not an avif"));
    }

    #[test]
    fn rejects_truncated_and_mutated_avif_without_panicking() {
        let start = std::time::Instant::now();
        for length in (0..LOSSLESS.len()).step_by(5) {
            let _ = decode(&LOSSLESS[..length]);
        }
        let mut state = 0x9e37_79b9_u32;
        for _ in 0..256 {
            let mut bytes = LOSSLESS.to_vec();
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let index = (state as usize) % bytes.len();
            bytes[index] ^= (state >> 16) as u8 | 1;
            let _ = decode(&bytes);
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "corrupt AVIF inputs must fail fast"
        );
    }

    #[test]
    fn rejects_a_huge_ispe_fast_and_without_a_panic() {
        let mut bytes = LOSSLESS.to_vec();
        let marker = bytes
            .windows(4)
            .position(|window| window == b"ispe")
            .expect("fixture has ispe");
        bytes[marker + 8..marker + 12].fill(0xff);
        bytes[marker + 12..marker + 16].fill(0xff);
        let start = std::time::Instant::now();
        assert!(crate::avif::dimensions(&bytes).is_none());
        assert!(crate::avif::decode(&bytes).is_none());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }
}

#[cfg(test)]
#[test]
fn reports_the_natural_size_of_an_svg_with_only_a_view_box() {
    let mut catalog = ImageCatalog::default();
    let url = Url::parse("https://example.test/ratio.svg").unwrap();
    let image = DecodedImage::decode(Resource {
        mime: "image/svg+xml".into(),
        bytes: br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 40"/>"#
            .as_slice()
            .into(),
    });
    assert_eq!(catalog.finish_element(url, image), Some([300, 100]));
}

#[cfg(test)]
#[test]
fn an_svg_image_has_a_sharp_bitmap_at_each_scale() {
    let url = Url::parse("https://example.test/half.svg").unwrap();
    let mut images = ImageCatalog::default();
    let mut load = |url: &Url, size: &str| {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" {size}><rect width="5" height="4"/></svg>"#
        );
        let resource = Resource::from_blob(svg.as_bytes(), "image/svg+xml".into());
        images.finish_element(url.clone(), DecodedImage::decode(resource));
    };
    load(&url, r#"width="10" height="4""#);
    let ratio = Url::parse("https://example.test/ratio.svg").unwrap();
    load(&ratio, r#"viewBox="0 0 10 5""#);
    let resources = Resources {
        pack: None,
        document_url: &url,
        blob_resolver: None,
    };

    let own = images.decoded_element_key(&url).unwrap();
    assert_eq!(images.at_scale(own, [1.0; 2]).key, own);
    let large = images.at_scale(own, [3.0, 2.0]);
    assert_eq!(large.scale, [3.0, 2.0]);
    assert_eq!(images.at_scale(own, [3.0, 2.0]), large);
    let bitmap = images.bitmap(large.key, resources).unwrap();
    assert_eq!(bitmap.size, [30, 8]);
    let alpha: Vec<_> = bitmap.pixels.chunks(4).take(30).map(|p| p[3]).collect();
    assert_eq!(alpha, [[255; 15], [0; 15]].concat());

    let other = images.at_scale(own, [2.0; 2]);
    assert_eq!(images.drop_other_sizes(&[own]), []);
    assert_eq!(images.drop_other_sizes(&[other.key]), [large.key]);
    assert_ne!(images.at_scale(own, [3.0, 2.0]).key, large.key);
    assert!(images.at_scale(own, [1e6; 2]).scale[0] <= 819.2);

    // Its natural size is 300 by 150, whatever its viewBox measures.
    let ratio = images.decoded_element_key(&ratio).unwrap();
    let whole = images.at_scale(ratio, [1.0; 2]);
    let bitmap = images.bitmap(whole.key, resources).unwrap();
    assert_eq!(bitmap.size, [300, 150]);
}
