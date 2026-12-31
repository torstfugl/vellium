// SPDX-License-Identifier: MIT
//! Where the elements of an inline SVG are, for scripts that measure them and
//! for the pointer. One pass finds them all, and the map stays until something
//! on the page changes, so that a chart can measure each of its labels.
use kurbo::{BezPath, Cap, Join, ParamCurve, ParamCurveArclen, Shape, Stroke, StrokeOpts};
use rustc_hash::{FxHashMap, FxHashSet};
use style::properties::ComputedValues;
use style_traits::ToCss;
use vellium_assets::{SvgShape, SvgShapeStroke};
use vellium_mirror::Document;
use vellium_types::{
    NodeId, Point, Rect, Size,
    fragment::{LineCap, LineJoin, PathCommand},
};

use crate::svg::Sources;

/// What of a shape the pointer hits.
#[derive(Clone, Copy, Debug, Default)]
struct Hits {
    fill: bool,
    stroke: bool,
    even_odd: bool,
}

/// What is noted of an SVG that is written to be mapped.
#[derive(Default)]
pub(crate) struct Names {
    /// The elements by the ids they are written with.
    nodes: FxHashMap<String, NodeId>,
    uses: FxHashSet<String>,
    empty: FxHashSet<String>,
    hits: FxHashMap<NodeId, Hits>,
}

impl Names {
    pub fn note(&mut self, name: String, node: NodeId, kind: &str, css: &ComputedValues) {
        if kind == "use" {
            self.uses.insert(name.clone());
        }
        self.nodes.insert(name, node);
        self.hits.insert(node, hits(css, kind));
    }

    /// Notes that nothing in a group has a box of its own.
    pub fn mark_empty(&mut self, name: &str) {
        self.empty.insert(name.to_owned());
    }

    fn map(&self, xml: &str) -> vellium_assets::SvgMap {
        let is_use = |id: &str| self.uses.contains(id);
        let is_empty = |id: &str| self.empty.contains(id);
        vellium_assets::svg_map(xml, &is_use, &is_empty).unwrap_or_default()
    }

    /// The outline of a shape in the coordinates of the SVG.
    pub fn outline_in(&self, xml: &str, node: NodeId) -> Option<BezPath> {
        let mut shapes = self.map(xml).shapes.into_iter();
        let shape = shapes.find(|shape| self.nodes.get(&shape.id) == Some(&node))?;
        Some(kurbo::Affine::new(shape.transform) * path(&shape.commands))
    }

    /// The box of an element in its own coordinates.
    pub fn bounds_in(&self, xml: &str, node: NodeId) -> Option<Rect> {
        let mut bounds = self.map(xml).bounds.into_iter();
        bounds.find_map(|(id, own, _)| (self.nodes.get(&id) == Some(&node)).then_some(own))
    }
}

fn hits(css: &ComputedValues, kind: &str) -> Hits {
    use style::{
        computed_values::{fill_rule, visibility},
        values::{computed::SVGPaintKind, specified::ui::PointerEvents as On},
    };
    let is_visible = css.get_inherited_box().visibility == visibility::T::Visible;
    // Text and images are hit wherever their boxes are.
    let is_box = matches!(kind, "text" | "tspan" | "textPath" | "image");
    let filled = is_box || !matches!(css.get_fill().kind, SVGPaintKind::None);
    let stroked = !matches!(css.get_stroke().kind, SVGPaintKind::None);
    let (fill, stroke) = match css.get_pointer_events() {
        _ if crate::paint::is_inert(css) => (false, false),
        On::None => (false, false),
        On::Auto | On::Visiblepainted => (is_visible && filled, is_visible && stroked),
        On::Visiblefill => (is_visible, false),
        On::Visiblestroke => (false, is_visible),
        On::Visible => (is_visible, is_visible),
        On::Painted => (filled, stroked),
        On::Fill => (true, false),
        On::Stroke => (false, true),
        On::All => (true, true),
    };
    Hits {
        fill,
        stroke,
        even_odd: css.get_inherited_svg().fill_rule == fill_rule::T::Evenodd,
    }
}

#[derive(Debug)]
struct Target {
    node: NodeId,
    hits: Hits,
    shape: SvgShape,
    path: BezPath,
}

/// Whether something in an SVG can be hit, though the SVG itself cannot.
pub(crate) fn takes_pointer(document: &Document, node: NodeId) -> bool {
    let children = document.children(node).unwrap_or_default();
    children.iter().any(|&child| {
        document.computed_style(child).is_some_and(|css| {
            *css.get_pointer_events() != style::values::specified::ui::PointerEvents::None
                && !crate::paint::is_inert(&css)
        }) || takes_pointer(document, child)
    })
}

#[derive(Debug)]
pub(crate) struct SvgMap {
    /// The box of an element in its own coordinates and in those of the SVG.
    bounds: FxHashMap<NodeId, (Rect, Rect)>,
    targets: Vec<Target>,
}

impl SvgMap {
    pub fn new(sources: Sources<'_>, root: NodeId, size: Size) -> Self {
        let mut names = Names::default();
        let xml = crate::svg::mapped_markup(sources, root, size, &mut names);
        let map = names.map(&xml);
        let is_empty = |id: &str| names.empty.contains(id);
        let bounds = map.bounds.into_iter().filter_map(|(id, own, outer)| {
            let point = |rect: Rect| Rect {
                size: Size::default(),
                ..rect
            };
            let node = *names.nodes.get(&id)?;
            let bounds = if is_empty(&id) {
                (point(own), point(outer))
            } else {
                (own, outer)
            };
            Some((node, bounds))
        });
        let targets = map.shapes.into_iter().filter_map(|shape| {
            let node = *names.nodes.get(&shape.id)?;
            let hits = names.hits.get(&node).copied().unwrap_or_default();
            Some(Target {
                node,
                hits,
                path: path(&shape.commands),
                shape,
            })
        });
        Self {
            bounds: bounds.collect(),
            targets: targets.collect(),
        }
    }

    pub fn bounds(&self, node: NodeId) -> Option<(Rect, Rect)> {
        self.bounds.get(&node).copied()
    }

    fn outline(&self, node: NodeId) -> Option<&BezPath> {
        let target = self.targets.iter().find(|target| target.node == node);
        target.map(|target| &target.path)
    }

    /// How long the outline of a shape is, in its own coordinates.
    pub fn length(&self, node: NodeId) -> f64 {
        let outline = self.outline(node);
        outline.map_or(0.0, |path| path.perimeter(ACCURACY))
    }

    /// The point this far along the outline of a shape, or at its end.
    pub fn point_at(&self, node: NodeId, length: f64) -> Option<Point> {
        let mut left = length.max(0.0);
        let mut found = None;
        for segment in self.outline(node)?.segments() {
            let whole = segment.arclen(ACCURACY);
            let at = if left < whole {
                segment.eval(segment.inv_arclen(left, ACCURACY))
            } else {
                segment.end()
            };
            found = Some(Point {
                x: at.x as f32,
                y: at.y as f32,
            });
            if left < whole {
                break;
            }
            left -= whole;
        }
        found
    }

    /// Whether a point in the coordinates of a shape is in its fill or on its
    /// stroke. Neither has to be painted.
    pub fn covers(
        &self,
        node: NodeId,
        css: &ComputedValues,
        point: Point,
        is_stroke: bool,
    ) -> bool {
        let Some(target) = self.targets.iter().find(|target| target.node == node) else {
            return false;
        };
        let point = kurbo::Point::new(point.x.into(), point.y.into());
        if is_stroke {
            let stroke = target.shape.stroke;
            in_stroke(stroke.or_else(|| said_stroke(css)), &target.path, point)
        } else {
            in_fill(&closed(&target.path), target.hits.even_odd, point)
        }
    }

    /// The elements at a point of the SVG, topmost first.
    pub fn hits(&self, point: Point) -> Vec<NodeId> {
        let mut found = Vec::new();
        for target in self.targets.iter().rev() {
            if !found.contains(&target.node) && target.contains(point) {
                found.push(target.node);
            }
        }
        found
    }
}

/// Of the lengths of curves.
const ACCURACY: f64 = 1e-3;

/// How far from an edge a point is on it, against rounding.
const EDGE: f64 = 1e-4;

impl Target {
    fn contains(&self, point: Point) -> bool {
        if !self.hits.fill && !self.hits.stroke {
            return false;
        }
        let Some(local) = into_shape(&self.shape, point) else {
            return false;
        };
        (self.hits.fill && in_fill(&self.path, self.hits.even_odd, local)
            || self.hits.stroke && in_stroke(self.shape.stroke, &self.path, local))
            && self.shape.clips.iter().all(|clip| {
                clip.iter().any(|shape| {
                    into_shape(shape, point)
                        .is_some_and(|local| path(&shape.commands).winding(local) != 0)
                })
            })
    }
}

fn into_shape(shape: &SvgShape, point: Point) -> Option<kurbo::Point> {
    let transform = kurbo::Affine::new(shape.transform);
    (transform.determinant() != 0.0)
        .then(|| transform.inverse() * kurbo::Point::new(point.x.into(), point.y.into()))
}

/// A path whose open parts end where they start, as they do to be filled.
fn closed(path: &BezPath) -> BezPath {
    let mut whole = BezPath::new();
    for element in path {
        if matches!(element, kurbo::PathEl::MoveTo(_)) && !whole.is_empty() {
            whole.close_path();
        }
        whole.push(element);
    }
    if !whole.is_empty() {
        whole.close_path();
    }
    whole
}

fn in_fill(path: &BezPath, even_odd: bool, point: kurbo::Point) -> bool {
    // Edges count as inside, whichever side of a shape they are on.
    let around = [
        (0.0, 0.0),
        (-EDGE, -EDGE),
        (EDGE, EDGE),
        (-EDGE, EDGE),
        (EDGE, -EDGE),
    ];
    around.iter().any(|&offset| {
        let winding = path.winding(point + offset);
        if even_odd {
            winding % 2 != 0
        } else {
            winding != 0
        }
    })
}

/// The stroke that a style asks for, whether it has a paint or not.
fn said_stroke(css: &ComputedValues) -> Option<SvgShapeStroke> {
    let own = css.get_inherited_svg();
    let font_size = css.get_font().font_size.used_size().px();
    let width = crate::svg_text::length(&own.stroke_width.to_css_string(), font_size, 0.0)?;
    Some(SvgShapeStroke {
        width: width.into(),
        cap: match own.stroke_linecap.to_css_string().as_str() {
            "round" => LineCap::Round,
            "square" => LineCap::Square,
            _ => LineCap::Butt,
        },
        join: match own.stroke_linejoin.to_css_string().as_str() {
            "round" => LineJoin::Round,
            "bevel" => LineJoin::Bevel,
            _ => LineJoin::Miter,
        },
        miter_limit: own.stroke_miterlimit.0.into(),
    })
}

fn in_stroke(stroke: Option<SvgShapeStroke>, path: &BezPath, point: kurbo::Point) -> bool {
    let Some(stroke) = stroke else {
        return false;
    };
    let reach = stroke.width * stroke.miter_limit.max(1.5);
    if !path.bounding_box().inflate(reach, reach).contains(point) {
        return false;
    }
    let style = Stroke::new(stroke.width)
        .with_caps(match stroke.cap {
            LineCap::Butt => Cap::Butt,
            LineCap::Round => Cap::Round,
            LineCap::Square => Cap::Square,
        })
        .with_join(match stroke.join {
            LineJoin::Miter => Join::Miter,
            LineJoin::Round => Join::Round,
            LineJoin::Bevel => Join::Bevel,
        })
        .with_miter_limit(stroke.miter_limit);
    kurbo::stroke(path.iter(), &style, &StrokeOpts::default(), 0.1).winding(point) != 0
}

fn path(commands: &[PathCommand]) -> BezPath {
    let point = |p: Point| kurbo::Point::new(p.x.into(), p.y.into());
    let mut path = BezPath::new();
    for command in commands {
        match *command {
            PathCommand::Move(to) => path.move_to(point(to)),
            PathCommand::Line(to) => path.line_to(point(to)),
            PathCommand::Quad { control, to } => path.quad_to(point(control), point(to)),
            PathCommand::Cubic {
                control1,
                control2,
                to,
            } => path.curve_to(point(control1), point(control2), point(to)),
            PathCommand::Close => path.close_path(),
        }
    }
    path
}
