// SPDX-License-Identifier: MIT

use std::{borrow::Cow, collections::HashMap, rc::Rc, sync::Arc};

use kurbo::{ParamCurveArclen, PathEl};
use resvg::{
    tiny_skia::{PathSegment, Pixmap, Transform},
    usvg::{self, Color, Group, Node, Opacity, Paint, PaintOrder},
};
use vellium_types::{
    Point, Rect,
    fragment::{
        BlendMode, Clip, ClipShape, ColorSpace, Edges, FillRule, GeometryBox, Gradient,
        GradientGeometry, GradientStop, HueInterpolation, LengthPercentage, LineCap, LineJoin,
        PaintColor, PathCommand, Position2D, RadialExtent, StopPosition, SvgGeometry, SvgPaint,
        SvgPath, SvgPicture, SvgStroke,
    },
};

use crate::ImageCatalog;

/// What starts the ids given to shapes with attributes that usvg drops.
const MARKED: &str = "vellium-marked-";

/// What usvg drops of a shape.
#[derive(Clone, Copy, Debug, Default)]
struct Marks {
    /// Its stroke keeps its width, for `vector-effect: non-scaling-stroke`.
    fixed_stroke: bool,
    /// What its dashes take its whole length to be.
    length: Option<f32>,
}

/// What an SVG draws: paths, as far as those can, and images of the rest, which
/// `images` holds. With `clipped` nothing outside of its size shows.
pub fn svg_geometry(xml: &str, clipped: bool, images: &mut ImageCatalog) -> Option<SvgGeometry> {
    let (xml, marks) = mark(xml);
    let tree = crate::svg_limits::parse(&xml, &crate::images::svg_options())?;
    let tree = Arc::new(tree);
    let (width, height) = (tree.size().width(), tree.size().height());
    let around = if clipped { 0.0 } else { UNCLIPPED };
    let mut reader = PathReader {
        marks,
        images,
        tree: &tree,
        area: Rect::new(
            -around,
            -around,
            width + 2.0 * around,
            height + 2.0 * around,
        ),
        place: Vec::new(),
        clips: Vec::new(),
        paths: Vec::new(),
        pictures: Vec::new(),
    };
    reader.group(tree.root(), 1.0);
    Some(SvgGeometry {
        paths: reader.paths.into(),
        pictures: reader.pictures.into(),
    })
}

/// All of an SVG as one image, which `images` holds.
pub fn svg_picture(xml: &str, images: &mut ImageCatalog) -> Option<SvgPicture> {
    let tree = crate::svg_limits::parse(xml, &crate::images::svg_options())?;
    let area = Rect::new(
        0.0,
        0.0,
        tree.size().width().ceil(),
        tree.size().height().ceil(),
    );
    let part = Part {
        tree: Arc::new(tree),
        place: Box::default(),
        origin: Point::default(),
        opacity: 1.0,
    };
    let size = [area.size.width as u32, area.size.height as u32];
    Some(SvgPicture {
        key: images.add_part(part, size),
        rect: area,
        clips: Box::default(),
        blend: BlendMode::Normal,
        above: 0,
    })
}

/// The element with an id in an SVG file and what it refers to in there, to put
/// into another SVG with all ids after a `prefix`.
pub fn svg_part(file: &[u8], id: &str, prefix: &str) -> Option<String> {
    let text = std::str::from_utf8(file).ok()?;
    let xml = roxmltree::Document::parse(text).ok()?;
    let with_id = |id: &str| {
        xml.descendants()
            .find(|node| node.attribute("id") == Some(id))
    };
    let mut wanted = vec![with_id(id)?];
    let mut taken = Vec::new();
    let mut part = String::from("<defs>");
    for node in xml.descendants() {
        if node.has_tag_name((SVG, "style")) {
            write_part(node, prefix, &mut part);
        }
    }
    while let Some(node) = wanted.pop() {
        if node.ancestors().any(|around| taken.contains(&around.id())) {
            continue;
        }
        taken.push(node.id());
        write_part(node, prefix, &mut part);
        let values = node.descendants().flat_map(|node| node.attributes());
        for value in values.map(|attribute| attribute.value()) {
            let whole = value.trim().strip_prefix('#').into_iter();
            let urls = value.split("url(").skip(1).filter_map(|url| {
                let url = url.split(')').next()?.trim();
                url.trim_matches(['"', '\'']).trim().strip_prefix('#')
            });
            wanted.extend(whole.chain(urls).filter_map(with_id));
        }
    }
    part.push_str("</defs>");
    Some(part)
}

const SVG: &str = "http://www.w3.org/2000/svg";

fn write_part(node: roxmltree::Node<'_, '_>, prefix: &str, to: &mut String) {
    let escape = |value: &str| {
        let value = value.replace('&', "&amp;").replace('<', "&lt;");
        value.replace('"', "&quot;")
    };
    if let Some(text) = node.text().filter(|_| node.is_text()) {
        to.push_str(&escape(text));
        return;
    }
    let name = node.tag_name();
    if !node.is_element() || name.namespace() != Some(SVG) {
        return;
    }
    to.push('<');
    to.push_str(name.name());
    for attribute in node.attributes() {
        let (name, value) = (attribute.name(), attribute.value());
        let is_plain = attribute.namespace().is_none();
        // `href` comes before its older form with a namespace.
        if !is_plain && (name != "href" || has_plain_href(node)) {
            continue;
        }
        let value = match name {
            "id" => format!("{prefix}{value}"),
            "href" if value.trim().starts_with('#') => {
                format!("#{prefix}{}", &value.trim()[1..])
            }
            _ => ["url(#", "url('#", "url(\"#"]
                .iter()
                .fold(value.to_owned(), |value, start| {
                    value.replace(start, &format!("{start}{prefix}"))
                }),
        };
        to.push(' ');
        to.push_str(name);
        to.push_str("=\"");
        to.push_str(&escape(&value));
        to.push('"');
    }
    to.push('>');
    for child in node.children() {
        write_part(child, prefix, to);
    }
    to.push_str("</");
    to.push_str(name.name());
    to.push('>');
}

fn has_plain_href(node: roxmltree::Node<'_, '_>) -> bool {
    let mut attributes = node.attributes();
    attributes.any(|attribute| attribute.name() == "href" && attribute.namespace().is_none())
}

/// How far around an SVG that nothing clips its pictures go.
const UNCLIPPED: f32 = 2048.0;

/// A node of an SVG, to draw as an image of its own.
#[derive(Debug)]
pub(crate) struct Part {
    tree: Arc<usvg::Tree>,
    /// Which child to go to from each group, from the root. All of it without any.
    place: Box<[usize]>,
    /// Where the image starts in the SVG.
    origin: Point,
    opacity: f32,
}

impl Part {
    pub fn draw(&self, size: [u32; 2], scale: [f64; 2]) -> Option<Pixmap> {
        crate::svg_limits::or_nothing(|| self.draw_in(size, scale))
    }

    fn draw_in(&self, size: [u32; 2], scale: [f64; 2]) -> Option<Pixmap> {
        let Some((last, around)) = self.place.split_last() else {
            let mut image = Pixmap::new(size[0], size[1])?;
            let transform = Transform::from_scale(scale[0] as f32, scale[1] as f32);
            resvg::render(&self.tree, transform, &mut image.as_mut());
            return Some(image);
        };
        let mut group = self.tree.root();
        for &child in around {
            let Node::Group(inner) = group.children().get(child)? else {
                return None;
            };
            group = inner;
        }
        let node = group.children().get(*last)?;
        let mut image = Pixmap::new(size[0], size[1])?;
        let transform = Transform::from_scale(scale[0] as f32, scale[1] as f32)
            .pre_translate(-self.origin.x, -self.origin.y)
            .pre_concat(group.abs_transform());
        // It moves the node to the start of the image itself.
        let bounds = node.abs_layer_bounding_box()?;
        let transform = transform.pre_translate(bounds.x(), bounds.y());
        resvg::render_node(node, transform, &mut image.as_mut());
        if self.opacity < 1.0 {
            for channel in image.data_mut() {
                *channel = (f32::from(*channel) * self.opacity).round() as u8;
            }
        }
        Some(image)
    }
}

/// How many times something is painted in a group, of which more than one can
/// overlap.
fn layers(group: &Group) -> usize {
    let count = |node: &Node| match node {
        Node::Group(group) => layers(group),
        Node::Path(path) if path.is_visible() => {
            usize::from(path.fill().is_some()) + usize::from(path.stroke().is_some())
        }
        Node::Path(_) => 0,
        _ => 1,
    };
    group.children().iter().map(count).sum()
}

/// Whether something in a group goes with what is below the group.
fn blends(group: &Group) -> bool {
    let blended = |node: &Node| {
        matches!(node, Node::Group(group)
            if group.blend_mode() != usvg::BlendMode::Normal || !isolates(group) && blends(group))
    };
    group.children().iter().any(blended)
}

/// Whether nothing in a group sees what is below it.
fn isolates(group: &Group) -> bool {
    group.isolate()
        || group.opacity() != Opacity::ONE
        || group.clip_path().is_some()
        || group.mask().is_some()
        || !group.filters().is_empty()
        || group.blend_mode() != usvg::BlendMode::Normal
}

/// Whether one path can stand for all shapes of a clip.
fn is_plain(clip: &usvg::ClipPath) -> bool {
    fn shapes(group: &Group, even_odd: &mut usize) -> Option<usize> {
        let mut count = 0;
        for child in group.children() {
            count += match child {
                Node::Group(group) if group.clip_path().is_some() => return None,
                Node::Group(group) => shapes(group, even_odd)?,
                Node::Path(path) => {
                    *even_odd += usize::from(fill_rule(path) == FillRule::EvenOdd);
                    1
                }
                _ => return None,
            };
        }
        Some(count)
    }
    let mut even_odd = 0;
    let count = shapes(clip.root(), &mut even_odd);
    count.is_some_and(|count| count < 2 || even_odd == 0) && clip.clip_path().is_none_or(is_plain)
}

/// Whether a group is more than the paths in it.
fn needs_picture(group: &Group) -> bool {
    group.mask().is_some()
        || !group.filters().is_empty()
        || group.blend_mode() != usvg::BlendMode::Normal
        || group.opacity() != Opacity::ONE && layers(group) > 1
        || isolates(group) && blends(group)
        || group.clip_path().is_some_and(|clip| !is_plain(clip))
}

/// Whether the paints of a path can be drawn as they are, in a space that
/// `own` moves.
fn is_painted(path: &usvg::Path) -> bool {
    let is_plain = |paint: &Paint| match paint {
        Paint::Color(_) | Paint::LinearGradient(_) => true,
        // Around its center only, and without a turn or skew of its circles.
        Paint::RadialGradient(gradient) => {
            let t = path.abs_transform().pre_concat(gradient.transform());
            let upright = |t: Transform| t.kx == 0.0 && t.ky == 0.0;
            gradient.fx() == gradient.cx()
                && gradient.fy() == gradient.cy()
                && gradient.fr().get() == 0.0
                && upright(t)
                && upright(gradient.transform())
        }
        Paint::Pattern(_) => false,
    };
    path.fill().is_none_or(|fill| is_plain(fill.paint()))
        && path.stroke().is_none_or(|stroke| is_plain(stroke.paint()))
}

fn blend(mode: usvg::BlendMode) -> BlendMode {
    use usvg::BlendMode as Mode;
    match mode {
        Mode::Normal => BlendMode::Normal,
        Mode::Multiply => BlendMode::Multiply,
        Mode::Screen => BlendMode::Screen,
        Mode::Overlay => BlendMode::Overlay,
        Mode::Darken => BlendMode::Darken,
        Mode::Lighten => BlendMode::Lighten,
        Mode::ColorDodge => BlendMode::ColorDodge,
        Mode::ColorBurn => BlendMode::ColorBurn,
        Mode::HardLight => BlendMode::HardLight,
        Mode::SoftLight => BlendMode::SoftLight,
        Mode::Difference => BlendMode::Difference,
        Mode::Exclusion => BlendMode::Exclusion,
        Mode::Hue => BlendMode::Hue,
        Mode::Saturation => BlendMode::Saturation,
        Mode::Color => BlendMode::Color,
        Mode::Luminosity => BlendMode::Luminosity,
        Mode::PlusLighter => BlendMode::PlusLighter,
    }
}

/// Gives each shape with such an attribute an id, and returns what they have.
fn mark(xml: &str) -> (Cow<'_, str>, HashMap<String, Marks>) {
    let mut all = HashMap::new();
    if !xml.contains("non-scaling-stroke") && !xml.contains("pathLength") {
        return (xml.into(), all);
    }
    let Ok(document) = roxmltree::Document::parse(xml) else {
        return (xml.into(), all);
    };
    let mut marked = String::with_capacity(xml.len());
    let mut written = 0;
    for node in document.descendants() {
        let effect = node.attribute("vector-effect").map(str::trim);
        let length = node.attribute("pathLength");
        let marks = Marks {
            fixed_stroke: effect == Some("non-scaling-stroke"),
            length: length
                .and_then(|length| length.trim().parse().ok())
                .filter(|length: &f32| *length > 0.0),
        };
        if !marks.fixed_stroke && marks.length.is_none() {
            continue;
        }
        if let Some(id) = node.attribute("id") {
            all.insert(id.to_owned(), marks);
            continue;
        }
        let start = node.range().start;
        let name = xml[start..].find([' ', '\t', '\n', '\r', '/', '>']);
        let at = start + name.unwrap_or_default();
        let id = format!("{MARKED}{}", all.len());
        marked.push_str(&xml[written..at]);
        marked.push_str(" id=\"");
        marked.push_str(&id);
        marked.push('"');
        written = at;
        all.insert(id, marks);
    }
    marked.push_str(&xml[written..]);
    (marked.into(), all)
}

/// How long an outline is.
fn length(commands: &[PathCommand]) -> f64 {
    let point = |p: Point| kurbo::Point::new(p.x.into(), p.y.into());
    let elements = commands.iter().map(|command| match *command {
        PathCommand::Move(to) => PathEl::MoveTo(point(to)),
        PathCommand::Line(to) => PathEl::LineTo(point(to)),
        PathCommand::Quad { control, to } => PathEl::QuadTo(point(control), point(to)),
        PathCommand::Cubic {
            control1,
            control2,
            to,
        } => PathEl::CurveTo(point(control1), point(control2), point(to)),
        PathCommand::Close => PathEl::ClosePath,
    });
    kurbo::segments(elements)
        .map(|segment| segment.arclen(1e-3))
        .sum()
}

struct PathReader<'a> {
    marks: HashMap<String, Marks>,
    images: &'a mut ImageCatalog,
    tree: &'a Arc<usvg::Tree>,
    /// Outside of it nothing shows.
    area: Rect,
    /// Which child of each group is read.
    place: Vec<usize>,
    /// Around what is read, in the space of the SVG.
    clips: Vec<Rc<[SvgShape]>>,
    paths: Vec<SvgPath>,
    pictures: Vec<SvgPicture>,
}

impl PathReader<'_> {
    /// Has an image stand for a node.
    fn picture(&mut self, node: &Node, opacity: f32) {
        let bounds = match node {
            Node::Group(group) => group.abs_layer_bounding_box().map(|rect| rect.to_rect()),
            _ => node.abs_stroke_bounding_box(),
        };
        // Edges take a part of the pixels around them.
        let Some(bounds) = bounds.map(rect).and_then(|bounds| {
            let (left, top) = (bounds.origin.x.floor() - 1.0, bounds.origin.y.floor() - 1.0);
            let (right, bottom) = (bounds.max_x().ceil() + 1.0, bounds.max_y().ceil() + 1.0);
            let around = Rect::new(left, top, right - left, bottom - top);
            around.intersection(&self.area)
        }) else {
            return;
        };
        let (left, top) = (bounds.origin.x.floor(), bounds.origin.y.floor());
        let size = [bounds.max_x().ceil() - left, bounds.max_y().ceil() - top];
        let part = Part {
            tree: Arc::clone(self.tree),
            place: self.place.as_slice().into(),
            origin: Point { x: left, y: top },
            opacity,
        };
        let clips = self.clips.iter();
        self.pictures.push(SvgPicture {
            key: self.images.add_part(part, size.map(|side| side as u32)),
            rect: Rect::new(left, top, size[0], size[1]),
            clips: clips
                .map(|shapes| clip(shapes, Transform::identity()))
                .collect(),
            blend: match node {
                Node::Group(group) => blend(group.blend_mode()),
                _ => BlendMode::Normal,
            },
            above: self.paths.len(),
        });
    }

    fn group(&mut self, group: &Group, opacity: f32) {
        let clips = self.clips.len();
        self.clips.extend(clips_of(group));
        let opacity = opacity * group.opacity().get();
        for (index, child) in group.children().iter().enumerate() {
            self.place.push(index);
            match child {
                Node::Group(group) if needs_picture(group) => self.picture(child, opacity),
                Node::Group(group) => self.group(group, opacity),
                Node::Image(_) => self.picture(child, opacity),
                Node::Path(path) if path.is_visible() && !is_painted(path) => {
                    self.picture(child, opacity);
                }
                Node::Path(path) if path.is_visible() => {
                    let t = path.abs_transform();
                    // Normalize uniform viewBox scales into viewport-space paths so
                    // paint rasterizes their coverage at the final CSS dimensions.
                    // A fixed stroke has the same width in there at any transform.
                    let marks = self.marks.get(path.id()).copied().unwrap_or_default();
                    let fixed = path.stroke().is_some() && marks.fixed_stroke;
                    // Without a stroke any transform does, and with one those that
                    // keep its width the same all around. A path that is
                    // transformed as it is drawn has softer edges.
                    let scale = t.sx.hypot(t.ky);
                    let near = |a: f32, b: f32| (a - b).abs() <= scale * 1e-5;
                    let turned = near(t.sx, t.sy) && near(t.kx, -t.ky)
                        || near(t.sx, -t.sy) && near(t.kx, t.ky);
                    let uniform = scale > 0.0 && (path.stroke().is_none() || turned);
                    let stroke_scale = if uniform && !fixed { scale } else { 1.0 };
                    let commands = path
                        .data()
                        .segments()
                        .map(|segment| {
                            command(segment, |p| {
                                if uniform || fixed {
                                    mapped_point(p.x, p.y, t)
                                } else {
                                    Point { x: p.x, y: p.y }
                                }
                            })
                        })
                        .collect::<Arc<[_]>>();
                    let dash_scale = match marks.length {
                        Some(all) => length(&commands) as f32 / all,
                        None => stroke_scale,
                    };
                    let fill = path.fill();
                    // From the space of the path to that of the commands.
                    let (own, t) = if uniform || fixed {
                        (t, Transform::identity())
                    } else {
                        (Transform::identity(), t)
                    };
                    let clips = self.clips.iter().map(|shapes| clip(shapes, t));
                    let mut shape = SvgPath {
                        commands,
                        fill: fill.and_then(|fill| {
                            paint(fill.paint(), opacity * fill.opacity().get(), own)
                        }),
                        fill_rule: fill_rule(path),
                        stroke: path.stroke().and_then(|stroke| {
                            Some(SvgStroke {
                                paint: paint(
                                    stroke.paint(),
                                    opacity * stroke.opacity().get(),
                                    own,
                                )?,
                                width: stroke.width().get() * stroke_scale,
                                dash_array: stroke
                                    .dasharray()
                                    .unwrap_or_default()
                                    .iter()
                                    .map(|dash| dash * dash_scale)
                                    .collect(),
                                dash_offset: stroke.dashoffset() * dash_scale,
                                line_cap: line_cap(stroke),
                                line_join: line_join(stroke),
                                miter_limit: stroke.miterlimit().get(),
                            })
                        }),
                        transform: [
                            [t.sx, t.ky, 0.0, 0.0],
                            [t.kx, t.sy, 0.0, 0.0],
                            [0.0, 0.0, 1.0, 0.0],
                            [t.tx, t.ty, 0.0, 1.0],
                        ],
                        clips: clips.collect(),
                    };
                    if shape.fill.is_some()
                        && shape.stroke.is_some()
                        && path.paint_order() == PaintOrder::StrokeAndFill
                    {
                        self.paths.push(SvgPath {
                            fill: None,
                            ..shape.clone()
                        });
                        shape.stroke = None;
                    }
                    self.paths.push(shape);
                }
                _ => {}
            }
            self.place.pop();
        }
        self.clips.truncate(clips);
    }
}

fn command(segment: PathSegment, point: impl Fn(resvg::tiny_skia::Point) -> Point) -> PathCommand {
    match segment {
        PathSegment::MoveTo(to) => PathCommand::Move(point(to)),
        PathSegment::LineTo(to) => PathCommand::Line(point(to)),
        PathSegment::QuadTo(control, to) => PathCommand::Quad {
            control: point(control),
            to: point(to),
        },
        PathSegment::CubicTo(c1, c2, to) => PathCommand::Cubic {
            control1: point(c1),
            control2: point(c2),
            to: point(to),
        },
        PathSegment::Close => PathCommand::Close,
    }
}

fn fill_rule(path: &usvg::Path) -> FillRule {
    match path.fill().map(|fill| fill.rule()) {
        Some(usvg::FillRule::EvenOdd) => FillRule::EvenOdd,
        _ => FillRule::NonZero,
    }
}

fn line_cap(stroke: &usvg::Stroke) -> LineCap {
    match stroke.linecap() {
        usvg::LineCap::Butt => LineCap::Butt,
        usvg::LineCap::Round => LineCap::Round,
        usvg::LineCap::Square => LineCap::Square,
    }
}

fn line_join(stroke: &usvg::Stroke) -> LineJoin {
    match stroke.linejoin() {
        usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => LineJoin::Miter,
        usvg::LineJoin::Round => LineJoin::Round,
        usvg::LineJoin::Bevel => LineJoin::Bevel,
    }
}

/// A paint for a path whose coordinates `own` moves.
fn paint(paint: &Paint, alpha: f32, own: Transform) -> Option<SvgPaint> {
    match paint {
        Paint::Color(color) => Some(SvgPaint::Color(paint_color(*color, alpha))),
        Paint::LinearGradient(gradient) => {
            let transform = own.pre_concat(gradient.transform());
            // Lines of one color stay lines, but may no longer stand upright
            // on the line of the gradient.
            let inverse = transform.invert()?;
            let (x, y) = (gradient.x2() - gradient.x1(), gradient.y2() - gradient.y1());
            let length = x * x + y * y;
            let along = Point {
                x: (x * inverse.sx + y * inverse.ky) / length,
                y: (x * inverse.kx + y * inverse.sy) / length,
            };
            let steep = along.x * along.x + along.y * along.y;
            let start = mapped_point(gradient.x1(), gradient.y1(), transform);
            let end = Point {
                x: start.x + along.x / steep,
                y: start.y + along.y / steep,
            };
            let (stops, reach) = stops(gradient, alpha);
            let end = Point {
                x: start.x + (end.x - start.x) * reach,
                y: start.y + (end.y - start.y) * reach,
            };
            let is_line = end.x.is_finite() && end.y.is_finite();
            is_line
                .then(|| gradient_paint(GradientGeometry::Between { start, end }, gradient, stops))
        }
        // Around its center only, and without a turn or skew of its circles.
        Paint::RadialGradient(gradient) => {
            let transform = own.pre_concat(gradient.transform());
            let (stops, reach) = stops(gradient, alpha);
            let radius = gradient.r().get() * reach;
            let position = |x, y| {
                let px = |px| LengthPercentage { px, fraction: 0.0 };
                Position2D { x: px(x), y: px(y) }
            };
            let center = mapped_point(gradient.cx(), gradient.cy(), transform);
            let geometry = GradientGeometry::Radial {
                center: position(center.x, center.y),
                extent: RadialExtent::Explicit(position(
                    radius * transform.sx.hypot(transform.kx),
                    radius * transform.sy.hypot(transform.ky),
                )),
                circle: false,
            };
            Some(gradient_paint(geometry, gradient, stops))
        }
        Paint::Pattern(_) => None,
    }
}

fn gradient_paint(
    geometry: GradientGeometry,
    gradient: &usvg::BaseGradient,
    stops: Box<[GradientStop]>,
) -> SvgPaint {
    SvgPaint::Gradient(Arc::new(Gradient {
        geometry,
        space: ColorSpace::Srgb,
        hue: HueInterpolation::Shorter,
        stops,
        repeating: gradient.spread_method() != usvg::SpreadMethod::Pad,
    }))
}

/// How many steps stand for a change of both a color and its alpha, which SVG
/// makes apart and CSS together.
const ALPHA_STEPS: u8 = 8;

/// The stops, and how far they reach in lengths of the gradient.
fn stops(gradient: &usvg::BaseGradient, alpha: f32) -> (Box<[GradientStop]>, f32) {
    let mut colors: Vec<(f32, [f32; 4])> = Vec::new();
    for stop in gradient.stops() {
        let color = stop.color();
        let [r, g, b] = [color.red, color.green, color.blue].map(|c| f32::from(c) / 255.0);
        let to = (stop.offset().get(), [r, g, b, stop.opacity().get() * alpha]);
        if let Some(&(offset, from)) = colors.last()
            && from[3] != to.1[3]
            && from[..3] != to.1[..3]
        {
            for step in 1..ALPHA_STEPS {
                let part = f32::from(step) / f32::from(ALPHA_STEPS);
                let mix = |a: f32, b: f32| a + (b - a) * part;
                let color = std::array::from_fn(|i| mix(from[i], to.1[i]));
                colors.push((mix(offset, to.0), color));
            }
        }
        colors.push(to);
    }
    if gradient.spread_method() != usvg::SpreadMethod::Pad {
        // It repeats from 0 to 1, wherever its stops are.
        if let Some(&(_, color)) = colors.first().filter(|first| first.0 > 0.0) {
            colors.insert(0, (0.0, color));
        }
        if let Some(&(_, color)) = colors.last().filter(|last| last.0 < 1.0) {
            colors.push((1.0, color));
        }
    }
    let reflects = gradient.spread_method() == usvg::SpreadMethod::Reflect;
    let reach = if reflects { 2.0 } else { 1.0 };
    if reflects {
        let back: Vec<_> = colors
            .iter()
            .rev()
            .map(|&(at, color)| (2.0 - at, color))
            .collect();
        colors.extend(back);
    }
    let stop = |(at, [r, g, b, a]): (f32, [f32; 4])| GradientStop::Color {
        position: Some(StopPosition::Length(LengthPercentage {
            px: 0.0,
            fraction: at / reach,
        })),
        color: PaintColor::srgb(r, g, b, a),
    };
    (colors.into_iter().map(stop).collect(), reach)
}

fn paint_color(color: Color, alpha: f32) -> PaintColor {
    let [r, g, b] = [color.red, color.green, color.blue].map(|c| f32::from(c) / 255.0);
    PaintColor::srgb(r, g, b, alpha)
}

fn mapped_point(x: f32, y: f32, t: Transform) -> Point {
    Point {
        x: x * t.sx + y * t.kx + t.tx,
        y: x * t.ky + y * t.sy + t.ty,
    }
}

/// The clip that lets the shapes through, in the space that `t` moves to that
/// of the SVG.
fn clip(shapes: &[SvgShape], t: Transform) -> Clip {
    let back = t.invert().unwrap_or_default();
    let mut commands = Vec::new();
    for shape in shapes {
        let [sx, ky, kx, sy, tx, ty] = shape.transform.map(|v| v as f32);
        let all = back.pre_concat(Transform::from_row(sx, ky, kx, sy, tx, ty));
        let point = |p: Point| mapped_point(p.x, p.y, all);
        commands.extend(shape.commands.iter().map(|command| command.map(point)));
    }
    let shape = match upright(&commands) {
        // A rect costs less than a path.
        Some(rect) => {
            let from_start = |px| LengthPercentage { px, fraction: 0.0 };
            let from_end = |px: f32| LengthPercentage {
                px: -px,
                fraction: 1.0,
            };
            ClipShape::Inset {
                edges: Edges {
                    top: from_start(rect.origin.y),
                    right: from_end(rect.max_x()),
                    bottom: from_end(rect.max_y()),
                    left: from_start(rect.origin.x),
                },
                radii: Default::default(),
            }
        }
        None => ClipShape::Path {
            commands: commands.into(),
            fill_rule: match shapes {
                [shape] => shape.fill_rule,
                _ => FillRule::NonZero,
            },
        },
    };
    Clip {
        reference_box: GeometryBox::Content,
        shape,
    }
}

/// The rect that the commands draw, if they do and it stands upright.
fn upright(commands: &[PathCommand]) -> Option<Rect> {
    use PathCommand::{Close, Line, Move};
    let &[Move(a), Line(b), Line(c), Line(d), Close] = commands else {
        return None;
    };
    let level = a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x;
    let turned = a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y;
    (level || turned).then(|| {
        let (x, y) = (a.x.min(c.x), a.y.min(c.y));
        Rect::new(x, y, a.x.max(c.x) - x, a.y.max(c.y) - y)
    })
}

/// Where the elements of an SVG are, by their ids.
#[derive(Debug, Default)]
pub struct SvgMap {
    /// The box of each element without strokes or clips, in its own coordinates
    /// and in those of the outer SVG.
    pub bounds: Vec<(String, Rect, Rect)>,
    /// The shapes, topmost last.
    pub shapes: Vec<SvgShape>,
}

#[derive(Debug)]
pub struct SvgShape {
    pub id: String,
    pub commands: Box<[PathCommand]>,
    /// From the coordinates of the commands to those of the outer SVG.
    pub transform: [f64; 6],
    pub fill_rule: FillRule,
    pub stroke: Option<SvgShapeStroke>,
    /// Each of them has a shape at any point that shows.
    pub clips: Vec<Rc<[SvgShape]>>,
}

#[derive(Clone, Copy, Debug)]
pub struct SvgShapeStroke {
    pub width: f64,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f64,
}

/// Reads where everything is. `is_use` tells the ids of `use` elements, whose
/// shapes stand for them, and `is_empty` those of groups with nothing in them
/// but a mark for their place.
pub fn svg_map(
    xml: &str,
    is_use: &dyn Fn(&str) -> bool,
    is_empty: &dyn Fn(&str) -> bool,
) -> Option<SvgMap> {
    let tree = crate::svg_limits::parse(xml, &crate::images::svg_options())?;
    let mut reader = MapReader {
        is_use,
        is_empty,
        map: SvgMap::default(),
        clips: Vec::new(),
        used: None,
    };
    reader.group(tree.root());
    Some(reader.map)
}

struct MapReader<'a> {
    is_use: &'a dyn Fn(&str) -> bool,
    is_empty: &'a dyn Fn(&str) -> bool,
    map: SvgMap,
    clips: Vec<Rc<[SvgShape]>>,
    used: Option<String>,
}

impl MapReader<'_> {
    /// Returns the box around the contents, in the coordinates of the group.
    fn group(&mut self, group: &Group) -> Option<Rect> {
        let clips = self.clips.len();
        self.clips.extend(clips_of(group));
        let id = group.id();
        let uses = self.used.is_none() && (self.is_use)(id);
        if uses {
            self.used = Some(id.to_owned());
        }
        let mut all: Option<Rect> = None;
        for child in group.children() {
            let (bounds, transform) = match child {
                Node::Group(child) => (self.group(child), child.transform()),
                Node::Path(path) => {
                    let bounds = path.bounding_box().map(rect);
                    if let Some(bounds) = bounds {
                        self.place(path.id(), bounds, path.abs_transform());
                    }
                    let id = self.used.clone().unwrap_or_else(|| path.id().to_owned());
                    let mut shape = shape(path, path.abs_transform(), id);
                    shape.clips.clone_from(&self.clips);
                    self.map.shapes.push(shape);
                    (bounds, Transform::identity())
                }
                Node::Image(image) => {
                    let bounds = rect(image.bounding_box());
                    self.place(image.id(), bounds, image.abs_transform());
                    (Some(bounds), Transform::identity())
                }
                Node::Text(_) => (None, Transform::identity()),
            };
            if let Some(bounds) = bounds {
                let bounds = mapped(bounds, transform);
                all = Some(all.map_or(bounds, |all| union(all, bounds)));
            }
        }
        if uses {
            self.used = None;
        }
        self.clips.truncate(clips);
        if let Some(bounds) = all {
            self.place(id, bounds, group.abs_transform());
        }
        all.filter(|_| !(self.is_empty)(id))
    }

    fn place(&mut self, id: &str, bounds: Rect, transform: Transform) {
        if !id.is_empty() && self.used.is_none() {
            let outer = mapped(bounds, transform);
            self.map.bounds.push((id.to_owned(), bounds, outer));
        }
    }
}

/// The shapes of each clip on a group. What shows is in one of each.
fn clips_of(group: &Group) -> impl Iterator<Item = Rc<[SvgShape]>> {
    let around = group.abs_transform();
    std::iter::successors(group.clip_path(), |path| path.clip_path()).map(move |path| {
        let mut shapes = Vec::new();
        clip_shapes(
            path.root(),
            around.pre_concat(path.transform()),
            &mut shapes,
        );
        shapes.into()
    })
}

fn clip_shapes(group: &Group, around: Transform, shapes: &mut Vec<SvgShape>) {
    for child in group.children() {
        match child {
            Node::Group(group) => clip_shapes(group, around, shapes),
            Node::Path(path) => {
                let transform = around.pre_concat(path.abs_transform());
                shapes.push(shape(path, transform, String::new()));
            }
            _ => {}
        }
    }
}

fn shape(path: &usvg::Path, t: Transform, id: String) -> SvgShape {
    let point = |p: resvg::tiny_skia::Point| Point { x: p.x, y: p.y };
    SvgShape {
        id,
        commands: path.data().segments().map(|s| command(s, point)).collect(),
        transform: [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(f64::from),
        fill_rule: fill_rule(path),
        stroke: path.stroke().map(|stroke| SvgShapeStroke {
            width: stroke.width().get().into(),
            cap: line_cap(stroke),
            join: line_join(stroke),
            miter_limit: stroke.miterlimit().get().into(),
        }),
        clips: Vec::new(),
    }
}

fn rect(r: usvg::Rect) -> Rect {
    Rect::new(r.x(), r.y(), r.width(), r.height())
}

fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.origin.x.min(b.origin.x), a.origin.y.min(b.origin.y));
    Rect::new(
        x,
        y,
        a.max_x().max(b.max_x()) - x,
        a.max_y().max(b.max_y()) - y,
    )
}

/// The box around a rect after a transform, as browsers have it: around the
/// corners and not around what is in it.
fn mapped(r: Rect, t: Transform) -> Rect {
    let [mut low, mut high] = [[f32::INFINITY; 2], [f32::NEG_INFINITY; 2]];
    for (x, y) in [
        (r.origin.x, r.origin.y),
        (r.max_x(), r.origin.y),
        (r.origin.x, r.max_y()),
        (r.max_x(), r.max_y()),
    ] {
        let corner = [x * t.sx + y * t.kx + t.tx, x * t.ky + y * t.sy + t.ty];
        for axis in 0..2 {
            low[axis] = low[axis].min(corner[axis]);
            high[axis] = high[axis].max(corner[axis]);
        }
    }
    Rect::new(low[0], low[1], high[0] - low[0], high[1] - low[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(xml: &str) -> Option<SvgGeometry> {
        svg_geometry(xml, true, &mut ImageCatalog::default())
    }

    #[test]
    fn projects_svg_viewbox_and_stroke_in_viewport_pixels() {
        let geometry = drawn(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="40" viewBox="0 0 10 10">
            <path d="M1,2 L3,4" fill="none" stroke="red" stroke-width="0.5" stroke-dasharray="1 2"/>
        </svg>"#,
        )
        .unwrap();
        let path = &geometry.paths[0];
        assert_eq!(
            path.commands[0],
            PathCommand::Move(Point { x: 14.0, y: 8.0 })
        );
        assert_eq!(
            path.commands[1],
            PathCommand::Line(Point { x: 22.0, y: 16.0 })
        );
        let stroke = path.stroke.as_ref().unwrap();
        assert_eq!(stroke.width, 2.0);
        assert_eq!(stroke.dash_array.as_ref(), &[4.0, 8.0]);
        assert!(path.fill.is_none());
    }

    #[test]
    fn dashes_are_parts_of_the_length_that_a_path_says_it_has() {
        let geometry = drawn(r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 10 10">
            <path d="M0,0 H8" pathLength="1" stroke="red" stroke-dasharray="0.5 1" stroke-dashoffset="0.25"/>
            <path d="M0,0 H4" pathLength="8" stroke="red" stroke-dasharray="2"/>
            <path d="M0,0 H4" pathLength="0" stroke="red" stroke-dasharray="2"/>
        </svg>"#)
        .unwrap();
        let dashes = geometry.paths.iter().map(|path| {
            let stroke = path.stroke.as_ref().unwrap();
            (stroke.dash_array.to_vec(), stroke.dash_offset)
        });
        assert_eq!(
            dashes.collect::<Vec<_>>(),
            [
                (vec![8.0, 16.0], 4.0),
                (vec![2.0, 2.0], 0.0),
                (vec![4.0, 4.0], 0.0)
            ]
        );
    }

    #[test]
    fn a_non_scaling_stroke_keeps_its_width() {
        let geometry = drawn(r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 80 80">
            <path d="M0,0 L9,9" stroke="red" stroke-width="2" vector-effect="non-scaling-stroke"/>
            <rect id="r" width="9" height="9" stroke="red" stroke-width="2" vector-effect="non-scaling-stroke"/>
            <g transform="scale(2 8)"><line x2="9" stroke="red" stroke-width="2" vector-effect="non-scaling-stroke"/></g>
            <path d="M0,0 L9,9" stroke="red" stroke-width="2"/>
        </svg>"#)
        .unwrap();
        let widths: Vec<_> = geometry
            .paths
            .iter()
            .map(|path| path.stroke.as_ref().unwrap().width)
            .collect();
        assert_eq!(widths, [2.0, 2.0, 2.0, 0.5]);
        // It is as wide in both directions where the shape is stretched.
        let line = &geometry.paths[2];
        assert_eq!(line.transform[0][0], line.transform[1][1]);
        assert_eq!(
            line.commands[1],
            PathCommand::Line(Point { x: 4.5, y: 0.0 })
        );
    }
    fn first_fill(gradient: &str) -> (GradientGeometry, Vec<f32>, bool) {
        let xml = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><defs>{gradient}</defs>
            <rect x="50" width="100" height="50" fill="url(#g)"/></svg>"#
        );
        let geometry = drawn(&xml).unwrap();
        let Some(SvgPaint::Gradient(gradient)) = &geometry.paths[0].fill else {
            panic!("a gradient")
        };
        let offset = |stop: &GradientStop| match stop {
            GradientStop::Color {
                position: Some(StopPosition::Length(at)),
                ..
            } => at.fraction,
            _ => panic!("a stop with a place"),
        };
        let offsets = gradient.stops.iter().map(offset).collect();
        (gradient.geometry, offsets, gradient.repeating)
    }

    #[test]
    fn gradients_lie_in_the_space_of_their_paths() {
        let stops = r#"<stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/>"#;
        let (line, offsets, repeats) = first_fill(&format!(
            r#"<linearGradient id="g">{stops}</linearGradient>"#
        ));
        let start = Point { x: 50.0, y: 0.0 };
        let end = Point { x: 150.0, y: 0.0 };
        assert_eq!(line, GradientGeometry::Between { start, end });
        assert_eq!((offsets, repeats), (vec![0.0, 1.0], false));

        // Stretched with its box, its lines of one color stay where they are
        // on the edges, and the line across them turns.
        let (line, ..) = first_fill(&format!(
            r#"<linearGradient id="g" y2="1">{stops}</linearGradient>"#
        ));
        let GradientGeometry::Between { start, end } = line else {
            panic!("a line")
        };
        assert_eq!(start, Point { x: 50.0, y: 0.0 });
        assert!(
            (end.x - 90.0).abs() < 0.001 && (end.y - 80.0).abs() < 0.001,
            "{end:?}"
        );

        let (line, offsets, repeats) = first_fill(&format!(
            r#"<linearGradient id="g" x2="0.25" spreadMethod="reflect">{stops}</linearGradient>"#
        ));
        let end = Point { x: 100.0, y: 0.0 };
        assert_eq!(line, GradientGeometry::Between { start, end });
        assert_eq!((offsets, repeats), (vec![0.0, 0.5, 0.5, 1.0], true));

        let (circle, ..) = first_fill(&format!(
            r#"<radialGradient id="g">{stops}</radialGradient>"#
        ));
        let px = |x, y| {
            let px = |px| LengthPercentage { px, fraction: 0.0 };
            Position2D { x: px(x), y: px(y) }
        };
        let expected = GradientGeometry::Radial {
            center: px(100.0, 25.0),
            extent: RadialExtent::Explicit(px(50.0, 25.0)),
            circle: false,
        };
        assert_eq!(circle, expected);
    }

    #[test]
    fn a_color_that_fades_as_it_changes_keeps_its_hue() {
        let (_, offsets, _) = first_fill(
            r#"<linearGradient id="g"><stop offset="0" stop-color="red"/>
            <stop offset="1" stop-color="blue" stop-opacity="0"/></linearGradient>"#,
        );
        assert_eq!(offsets.len(), usize::from(ALPHA_STEPS) + 1);
        assert_eq!(offsets[4], 0.5);
    }

    #[test]
    fn what_is_more_than_paths_becomes_a_picture_in_its_place() {
        let mut images = ImageCatalog::default();
        let xml = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><defs>
            <mask id="m"><rect width="40" height="40" fill="#fff"/></mask>
            <pattern id="p" width="4" height="4" patternUnits="userSpaceOnUse"><rect width="2" height="2"/></pattern></defs>
            <rect width="9" height="9"/>
            <rect x="10" y="10" width="8" height="6" mask="url(#m)"/>
            <g opacity=".5"><rect width="9" height="9"/></g>
            <g opacity=".5"><rect width="9" height="9"/><rect width="5" height="5"/></g>
            <rect x="30" width="20" height="9" fill="url(#p)"/></svg>"##;
        let geometry = svg_geometry(xml, true, &mut images).unwrap();
        // Nothing overlaps in the first group, which needs no picture.
        assert_eq!(geometry.paths.len(), 2);
        let above: Vec<_> = geometry.pictures.iter().map(|p| p.above).collect();
        assert_eq!(above, [1, 2, 2]);
        assert_eq!(geometry.pictures[0].rect, Rect::new(9.0, 9.0, 10.0, 8.0));
        // Only as far as the SVG goes.
        assert_eq!(geometry.pictures[2].rect, Rect::new(29.0, 0.0, 11.0, 10.0));
        let url = url::Url::parse("https://app.test/").unwrap();
        let resources = crate::Resources {
            pack: None,
            document_url: &url,
            blob_resolver: None,
        };
        let bitmap = images.bitmap(geometry.pictures[1].key, resources).unwrap();
        // Black at half, and no more where the two are over each other.
        let at = |x: usize, y: usize| bitmap.pixels[(y * bitmap.size[0] as usize + x) * 4 + 3];
        assert_eq!((at(2, 2), at(7, 7)), (at(7, 7), at(2, 2)));
        assert!((127..=128).contains(&at(2, 2)));
        let key = geometry.pictures[1].key;
        assert!(images.is_part(key));
        images.drop_part(key);
        assert!(images.bitmap(key, resources).is_none());
    }

    #[test]
    fn a_part_of_a_file_brings_what_it_refers_to() {
        let file = br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">
            <linearGradient id="g"><stop stop-color="red"/></linearGradient><path id="other" d="M0 0"/>
            <symbol id="a"><path fill="url('#g')" d="M1 1"/><use xlink:href="#b"/></symbol><g id="b"/></svg>"##;
        let part = svg_part(file, "a", "x-").unwrap();
        for text in [
            r#"id="x-a""#,
            r#"id="x-g""#,
            r#"id="x-b""#,
            "url('#x-g')",
            r##"href="#x-b""##,
        ] {
            assert!(part.contains(text), "{text} in {part}");
        }
        assert!(!part.contains("other"));
        assert_eq!(svg_part(file, "missing", "x-"), None);
    }

    #[test]
    fn turned_shapes_are_drawn_where_they_are() {
        let geometry = drawn(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" viewBox="0 0 20 20">
            <path d="M0 0H4" stroke="red" stroke-width="3" transform="rotate(90)"/>
            <path d="M1 1H4L2 5Z" transform="skewX(45)"/>
            <path d="M0 0H4" stroke="red" transform="scale(1 2)"/>
        </svg>"#,
        )
        .unwrap();
        let [turned, skewed, stretched] = &*geometry.paths else {
            panic!("three shapes")
        };
        assert_eq!(turned.stroke.as_ref().unwrap().width, 6.0);
        let PathCommand::Line(end) = turned.commands[1] else {
            panic!("a line")
        };
        assert!(end.x.abs() < 1e-4 && (end.y - 8.0).abs() < 1e-4, "{end:?}");
        assert_eq!(
            skewed.commands[0],
            PathCommand::Move(Point { x: 4.0, y: 2.0 })
        );
        // Its stroke is wider one way than the other.
        assert_eq!(stretched.transform[1][1], 4.0);
        assert_eq!(stretched.stroke.as_ref().unwrap().width, 1.0);
    }

    #[test]
    fn clips_of_all_groups_apply_in_the_space_of_the_path() {
        let geometry = drawn(r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs>
            <clipPath id="a"><rect x="10" y="20" width="30" height="40"/></clipPath>
            <clipPath id="b"><circle cx="20" cy="20" r="5"/></clipPath>
            <clipPath id="none"/></defs>
            <g clip-path="url(#a)"><g transform="scale(2 1)" clip-path="url(#b)"><rect width="9" height="9" stroke="red"/></g></g>
            <rect width="9" height="9"/>
        </svg>"##)
        .unwrap();
        let [clipped, free] = &*geometry.paths else {
            panic!("two shapes")
        };
        assert!(free.clips.is_empty());
        let [
            ClipShape::Inset { edges, .. },
            ClipShape::Path { commands, .. },
        ] = [&clipped.clips[0].shape, &clipped.clips[1].shape]
        else {
            panic!("a rect and a path: {:?}", clipped.clips)
        };
        // Half as far to the side, as the path is stretched to twice its width.
        assert_eq!((edges.left.px, edges.top.px), (5.0, 20.0));
        assert_eq!((edges.right.px, edges.bottom.px), (-20.0, -60.0));
        assert_eq!(commands[0], PathCommand::Move(Point { x: 25.0, y: 20.0 }));
    }
}
