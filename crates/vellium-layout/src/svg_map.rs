// SPDX-License-Identifier: MIT
//! Where the elements of an inline SVG are, for scripts that measure them and
//! for the pointer. One pass finds them all, and the map stays until something
//! on the page changes, so that a chart can measure each of its labels.
use kurbo::{BezPath, Cap, Join, ParamCurve, ParamCurveArclen, Shape, Stroke, StrokeOpts};
use rustc_hash::{FxHashMap, FxHashSet};
use style::properties::ComputedValues;
use vellium_assets::SvgShape;
use vellium_mirror::Document;
use vellium_text::Fonts;
use vellium_types::{
    NodeId, Point, Rect, Size,
    fragment::{LineCap, LineJoin, PathCommand},
};

use crate::svg::write_node;

/// What of a shape the pointer hits.
#[derive(Clone, Copy, Debug, Default)]
struct Hits {
    fill: bool,
    stroke: bool,
    even_odd: bool,
}

/// What `write_node` notes when it writes an SVG to be mapped.
pub(crate) struct Names {
    /// The elements by the ids they are written with.
    nodes: FxHashMap<String, NodeId>,
    uses: FxHashSet<String>,
    empty: FxHashSet<String>,
    hits: FxHashMap<NodeId, Hits>,
}

impl Names {
    /// The id of an element in the written SVG, which is its own if it is the
    /// first with that.
    pub fn name(&mut self, document: &Document, node: NodeId, kind: &str) -> String {
        let own = document.attribute(node, "id").map(String::from_utf16_lossy);
        let name = own
            .filter(|id| !id.is_empty() && !self.nodes.contains_key(id))
            .unwrap_or_else(|| {
                let mut name = format!("vellium-map-{}", node.raw());
                while self.nodes.contains_key(&name) {
                    name.push('_');
                }
                name
            });
        self.nodes.insert(name.clone(), node);
        if kind == "use" {
            self.uses.insert(name.clone());
        }
        if let Some(css) = document.computed_style(node) {
            self.hits.insert(node, hits(&css, kind));
        }
        name
    }

    /// Notes that nothing in a group has a box of its own.
    pub fn mark_empty(&mut self, name: &str) {
        self.empty.insert(name.to_owned());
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

#[derive(Debug)]
pub(crate) struct SvgMap {
    /// The box of an element in its own coordinates and in those of the SVG.
    bounds: FxHashMap<NodeId, (Rect, Rect)>,
    targets: Vec<Target>,
}

impl SvgMap {
    pub fn new(document: &Document, fonts: &mut Fonts, root: NodeId, size: Size) -> Self {
        let mut names = Names {
            nodes: FxHashMap::default(),
            uses: FxHashSet::default(),
            empty: FxHashSet::default(),
            hits: FxHashMap::default(),
        };
        let mut xml = String::new();
        write_node(
            document,
            fonts,
            root,
            Some(size),
            Some(&mut names),
            &mut xml,
        );
        let is_empty = |id: &str| names.empty.contains(id);
        let map = vellium_assets::svg_map(&xml, &|id| names.uses.contains(id), &is_empty)
            .unwrap_or_default();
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
        // Edges count as inside, whichever side of a shape they are on.
        let around = [
            (0.0, 0.0),
            (-EDGE, -EDGE),
            (EDGE, EDGE),
            (-EDGE, EDGE),
            (EDGE, -EDGE),
        ];
        let in_fill = self.hits.fill
            && around.iter().any(|&offset| {
                let winding = self.path.winding(local + offset);
                if self.hits.even_odd {
                    winding % 2 != 0
                } else {
                    winding != 0
                }
            });
        (in_fill || self.hits.stroke && in_stroke(&self.shape, &self.path, local))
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

fn in_stroke(shape: &SvgShape, path: &BezPath, point: kurbo::Point) -> bool {
    let Some(stroke) = &shape.stroke else {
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
