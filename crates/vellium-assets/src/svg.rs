// SPDX-License-Identifier: MIT

use std::{borrow::Cow, collections::HashSet, rc::Rc};

use resvg::{
    tiny_skia::{PathSegment, Transform},
    usvg::{self, Color, Group, Node, Paint, PaintOrder},
};
use vellium_types::{
    Point, Rect,
    fragment::{
        FillRule, LineCap, LineJoin, PaintColor, PathCommand, SvgGeometry, SvgPaint, SvgPath,
        SvgStroke,
    },
};

/// The id given to a shape whose stroke keeps its width, because usvg drops `vector-effect`.
const FIXED_STROKE: &str = "vellium-fixed-stroke";

pub fn svg_geometry(xml: &str) -> Option<SvgGeometry> {
    let (xml, fixed) = mark_fixed_strokes(xml);
    let tree = usvg::Tree::from_str(&xml, &crate::images::svg_options()).ok()?;
    let mut paths = Vec::new();
    collect_paths(tree.root(), 1.0, &fixed, &mut paths);
    Some(SvgGeometry {
        paths: paths.into_boxed_slice(),
    })
}

/// Give each `vector-effect: non-scaling-stroke` shape an id, and return the ids of them all.
fn mark_fixed_strokes(xml: &str) -> (Cow<'_, str>, HashSet<String>) {
    let mut ids = HashSet::new();
    if !xml.contains("non-scaling-stroke") {
        return (xml.into(), ids);
    }
    let Ok(document) = roxmltree::Document::parse(xml) else {
        return (xml.into(), ids);
    };
    let mut marked = String::with_capacity(xml.len());
    let mut written = 0;
    for node in document.descendants() {
        if node.attribute("vector-effect").map(str::trim) != Some("non-scaling-stroke") {
            continue;
        }
        if let Some(id) = node.attribute("id") {
            ids.insert(id.to_owned());
            continue;
        }
        let start = node.range().start;
        let name = xml[start..].find([' ', '\t', '\n', '\r', '/', '>']);
        let at = start + name.unwrap_or_default();
        marked.push_str(&xml[written..at]);
        marked.push_str(" id=\"");
        marked.push_str(FIXED_STROKE);
        marked.push('"');
        written = at;
        ids.insert(FIXED_STROKE.to_owned());
    }
    marked.push_str(&xml[written..]);
    (marked.into(), ids)
}

fn collect_paths(group: &Group, opacity: f32, fixed: &HashSet<String>, paths: &mut Vec<SvgPath>) {
    let opacity = opacity * group.opacity().get();
    for child in group.children() {
        match child {
            Node::Group(group) => collect_paths(group, opacity, fixed, paths),
            Node::Path(path) if path.is_visible() => {
                let t = path.abs_transform();
                // Normalize uniform viewBox scales into viewport-space paths so
                // paint rasterizes their coverage at the final CSS dimensions.
                // A fixed stroke has the same width in there at any transform.
                let fixed = path.stroke().is_some() && fixed.contains(path.id());
                let uniform = t.kx == 0.0 && t.ky == 0.0 && t.sx == t.sy && t.sx > 0.0;
                let stroke_scale = if uniform && !fixed { t.sx } else { 1.0 };
                let commands = path
                    .data()
                    .segments()
                    .map(|segment| {
                        command(segment, |p| {
                            if uniform || fixed {
                                Point {
                                    x: p.x * t.sx + p.y * t.kx + t.tx,
                                    y: p.x * t.ky + p.y * t.sy + t.ty,
                                }
                            } else {
                                Point { x: p.x, y: p.y }
                            }
                        })
                    })
                    .collect();
                let fill = path.fill();
                let fill_rule = match fill.map(|fill| fill.rule()) {
                    Some(usvg::FillRule::EvenOdd) => FillRule::EvenOdd,
                    _ => FillRule::NonZero,
                };
                let t = if uniform || fixed {
                    Transform::identity()
                } else {
                    t
                };
                let mut shape = SvgPath {
                    commands,
                    fill: fill.and_then(|fill| paint(fill.paint(), opacity * fill.opacity().get())),
                    fill_rule,
                    stroke: path.stroke().and_then(|stroke| {
                        Some(SvgStroke {
                            paint: paint(stroke.paint(), opacity * stroke.opacity().get())?,
                            width: stroke.width().get() * stroke_scale,
                            dash_array: stroke
                                .dasharray()
                                .unwrap_or_default()
                                .iter()
                                .map(|dash| dash * stroke_scale)
                                .collect(),
                            dash_offset: stroke.dashoffset() * stroke_scale,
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
                    clip: None,
                };
                if shape.fill.is_some()
                    && shape.stroke.is_some()
                    && path.paint_order() == PaintOrder::StrokeAndFill
                {
                    paths.push(SvgPath {
                        fill: None,
                        ..shape.clone()
                    });
                    shape.stroke = None;
                }
                paths.push(shape);
            }
            _ => {}
        }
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

fn paint(paint: &Paint, alpha: f32) -> Option<SvgPaint> {
    match paint {
        Paint::Color(Color { red, green, blue }) => {
            let [r, g, b] = [red, green, blue].map(|&channel| f32::from(channel) / 255.0);
            Some(SvgPaint::Color(PaintColor::srgb(r, g, b, alpha)))
        }
        _ => None,
    }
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
    pub stroke: Option<SvgShapeStroke>,
    /// Each of them has a shape at any point that shows.
    pub clips: Vec<Rc<[SvgShape]>>,
}

#[derive(Debug)]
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
    let tree = usvg::Tree::from_str(xml, &crate::images::svg_options()).ok()?;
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
        let mut clip = group.clip_path();
        while let Some(path) = clip {
            let mut shapes = Vec::new();
            let around = group.abs_transform().pre_concat(path.transform());
            clip_shapes(path.root(), around, &mut shapes);
            self.clips.push(shapes.into());
            clip = path.clip_path();
        }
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

    #[test]
    fn projects_svg_viewbox_and_stroke_in_viewport_pixels() {
        let geometry = svg_geometry(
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
    fn a_non_scaling_stroke_keeps_its_width() {
        let geometry = svg_geometry(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 80 80">
            <path d="M0,0 L9,9" stroke="red" stroke-width="2" vector-effect="non-scaling-stroke"/>
            <rect id="r" width="9" height="9" stroke="red" stroke-width="2" vector-effect="non-scaling-stroke"/>
            <g transform="scale(2 8)"><line x2="9" stroke="red" stroke-width="2" vector-effect="non-scaling-stroke"/></g>
            <path d="M0,0 L9,9" stroke="red" stroke-width="2"/>
        </svg>"#,
        )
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
}
