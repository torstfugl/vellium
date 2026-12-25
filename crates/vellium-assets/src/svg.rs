// SPDX-License-Identifier: MIT

use std::{borrow::Cow, collections::HashSet};

use resvg::{
    tiny_skia::PathSegment,
    usvg::{self, Color, Group, Node, Paint, PaintOrder},
};
use vellium_types::{
    Point,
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
                        let point = |p: resvg::tiny_skia::Point| {
                            if uniform || fixed {
                                Point {
                                    x: p.x * t.sx + p.y * t.kx + t.tx,
                                    y: p.x * t.ky + p.y * t.sy + t.ty,
                                }
                            } else {
                                Point { x: p.x, y: p.y }
                            }
                        };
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
                    })
                    .collect();
                let fill = path.fill();
                let fill_rule = match fill.map(|fill| fill.rule()) {
                    Some(usvg::FillRule::EvenOdd) => FillRule::EvenOdd,
                    _ => FillRule::NonZero,
                };
                let t = if uniform || fixed {
                    resvg::tiny_skia::Transform::identity()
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
                            line_cap: match stroke.linecap() {
                                usvg::LineCap::Butt => LineCap::Butt,
                                usvg::LineCap::Round => LineCap::Round,
                                usvg::LineCap::Square => LineCap::Square,
                            },
                            line_join: match stroke.linejoin() {
                                usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => {
                                    LineJoin::Miter
                                }
                                usvg::LineJoin::Round => LineJoin::Round,
                                usvg::LineJoin::Bevel => LineJoin::Bevel,
                            },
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

fn paint(paint: &Paint, alpha: f32) -> Option<SvgPaint> {
    match paint {
        Paint::Color(Color { red, green, blue }) => {
            let [r, g, b] = [red, green, blue].map(|&channel| f32::from(channel) / 255.0);
            Some(SvgPaint::Color(PaintColor::srgb(r, g, b, alpha)))
        }
        _ => None,
    }
}

/// Bounding box without stroke or clipping, in local and outer SVG coordinates.
pub fn svg_bounds(xml: &str, id: &str) -> Option<(vellium_types::Rect, vellium_types::Rect)> {
    let tree = usvg::Tree::from_str(xml, &crate::images::svg_options()).ok()?;
    let node = tree.node_by_id(id)?;
    let rect = |r: usvg::Rect| vellium_types::Rect::new(r.x(), r.y(), r.width(), r.height());
    Some((rect(node.bounding_box()?), rect(node.abs_bounding_box()?)))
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
