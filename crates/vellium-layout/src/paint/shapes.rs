// SPDX-License-Identifier: MIT

use std::sync::Arc;

use kurbo::{Arc as Ellipse, SvgArc, Vec2};
use style::values::{
    computed::{
        CSSPixelLength, ClipRectOrAuto, LengthPercentage as CssLength, Position,
        basic_shape::{
            BasicShape, ClipPath, FillRule as CssFillRule, PathOrShapeFunction, ShapeRadius,
        },
        length::LengthOrAuto,
    },
    generics::{
        basic_shape::{
            ArcSize, ArcSweep, AxisEndPoint, CommandEndPoint, ControlPoint, ControlReference,
            CoordinatePair, GenericShapeCommand as Command, ShapeBox, ShapeGeometryBox,
        },
        position::GenericPositionOrAuto,
    },
};
use vellium_types::{
    Point, Rect, Size,
    fragment::{
        Clip, ClipShape, Edges, FillRule, GeometryBox, LengthPercentage, PathCommand, Position2D,
    },
};

use super::{BoxSizes, length_percentage, position2d, radius};

/// What the `clip` property leaves of a box, from the origin of its border box.
pub(super) fn clip_rect(css: &ClipRectOrAuto, border: Size) -> Option<Rect> {
    let ClipRectOrAuto::Rect(rect) = css else {
        return None;
    };
    let edge = |edge: &LengthOrAuto, auto: f32| match edge {
        LengthOrAuto::Auto => auto,
        LengthOrAuto::LengthPercentage(length) => length.px(),
    };
    let (left, top) = (edge(&rect.left, 0.0), edge(&rect.top, 0.0));
    let right = edge(&rect.right, border.width);
    let bottom = edge(&rect.bottom, border.height);
    Some(Rect::new(
        left,
        top,
        (right - left).max(0.0),
        (bottom - top).max(0.0),
    ))
}

pub(super) fn clip(css: &ClipPath, sizes: BoxSizes) -> Option<Clip> {
    let BoxSizes {
        margin,
        border,
        padding,
        content,
    } = sizes;
    let (shape, geometry) = match css {
        ClipPath::Shape(shape, geometry) => (Some(shape.as_ref()), *geometry),
        ClipPath::Box(geometry) => (None, *geometry),
        ClipPath::None | ClipPath::Url(_) => return None,
    };
    let (reference_box, size) = match geometry {
        ShapeGeometryBox::FillBox => (GeometryBox::Fill, content),
        ShapeGeometryBox::StrokeBox => (GeometryBox::Stroke, border),
        ShapeGeometryBox::ViewBox => (GeometryBox::View, border),
        ShapeGeometryBox::ShapeBox(ShapeBox::MarginBox) => (GeometryBox::Margin, margin),
        ShapeGeometryBox::ShapeBox(ShapeBox::PaddingBox) => (GeometryBox::Padding, padding),
        ShapeGeometryBox::ShapeBox(ShapeBox::ContentBox) => (GeometryBox::Content, content),
        ShapeGeometryBox::ElementDependent | ShapeGeometryBox::ShapeBox(ShapeBox::BorderBox) => {
            (GeometryBox::Border, border)
        }
    };
    let shape = shape.map_or(ClipShape::Box, |shape| basic_shape(shape, size));
    Some(Clip {
        reference_box,
        shape,
    })
}

/// A shape in a reference box of this size.
pub(crate) fn basic_shape(shape: &BasicShape, size: Size) -> ClipShape {
    match shape {
        BasicShape::Rect(inset) => ClipShape::Inset {
            edges: Edges {
                top: length_percentage(&inset.rect.0),
                right: length_percentage(&inset.rect.1),
                bottom: length_percentage(&inset.rect.2),
                left: length_percentage(&inset.rect.3),
            },
            radii: [
                radius(&inset.round.top_left),
                radius(&inset.round.top_right),
                radius(&inset.round.bottom_right),
                radius(&inset.round.bottom_left),
            ],
        },
        BasicShape::Circle(circle) => {
            let center = center(&circle.position);
            let [x, y] = distances(center, size);
            let extent = match circle.radius {
                ShapeRadius::Length(ref length) => {
                    resolve(length_percentage(&length.0), diagonal(size))
                }
                ShapeRadius::ClosestSide | ShapeRadius::ClosestCorner => x[0].min(y[0]),
                ShapeRadius::FarthestSide | ShapeRadius::FarthestCorner => x[1].max(y[1]),
            };
            let radius = LengthPercentage {
                px: extent,
                fraction: 0.0,
            };
            ClipShape::Ellipse {
                center,
                radii: Position2D {
                    x: radius,
                    y: radius,
                },
            }
        }
        BasicShape::Ellipse(ellipse) => {
            let center = center(&ellipse.position);
            let [x, y] = distances(center, size);
            let axis = |radius: &ShapeRadius, [near, far]: [f32; 2]| match radius {
                ShapeRadius::Length(length) => length_percentage(&length.0),
                ShapeRadius::ClosestSide | ShapeRadius::ClosestCorner => LengthPercentage {
                    px: near,
                    fraction: 0.0,
                },
                ShapeRadius::FarthestSide | ShapeRadius::FarthestCorner => LengthPercentage {
                    px: far,
                    fraction: 0.0,
                },
            };
            ClipShape::Ellipse {
                center,
                radii: Position2D {
                    x: axis(&ellipse.semiaxis_x, x),
                    y: axis(&ellipse.semiaxis_y, y),
                },
            }
        }
        BasicShape::Polygon(polygon) => ClipShape::Polygon {
            fill_rule: fill_rule(polygon.fill),
            points: polygon
                .coordinates
                .iter()
                .map(|point| Position2D {
                    x: length_percentage(&point.0),
                    y: length_percentage(&point.1),
                })
                .collect(),
        },
        BasicShape::PathOrShape(PathOrShapeFunction::Path(path)) => ClipShape::Path {
            commands: outline(path.path.commands(), &Numbers),
            fill_rule: fill_rule(path.fill),
        },
        BasicShape::PathOrShape(PathOrShapeFunction::Shape(shape)) => ClipShape::Path {
            commands: outline(shape.commands(), &Lengths(size)),
            fill_rule: fill_rule(shape.fill),
        },
    }
}

fn fill_rule(rule: CssFillRule) -> FillRule {
    match rule {
        CssFillRule::Nonzero => FillRule::NonZero,
        CssFillRule::Evenodd => FillRule::EvenOdd,
    }
}

/// How the numbers in `path()` and the lengths in `shape()` measure.
trait Measure {
    type Angle;
    type Axis;
    type Position;
    type Length;

    fn radians(&self, angle: &Self::Angle) -> f64;
    /// A place on the horizontal or the vertical axis.
    fn axis(&self, value: &Self::Axis, vertical: bool) -> f64;
    fn position(&self, value: &Self::Position) -> kurbo::Point;
    fn length(&self, value: &Self::Length, vertical: bool) -> f64;
    /// The radius of an arc, which takes a percentage of both sides.
    fn radius(&self, value: &Self::Length) -> f64;
}

struct Numbers;

impl Measure for Numbers {
    type Angle = f32;
    type Axis = f32;
    type Position = style::values::specified::svg_path::SVGPathPosition;
    type Length = f32;

    fn radians(&self, angle: &f32) -> f64 {
        f64::from(*angle).to_radians()
    }

    fn axis(&self, value: &f32, _: bool) -> f64 {
        f64::from(*value)
    }

    fn position(&self, value: &Self::Position) -> kurbo::Point {
        kurbo::Point::new(f64::from(value.horizontal), f64::from(value.vertical))
    }

    fn length(&self, value: &f32, _: bool) -> f64 {
        f64::from(*value)
    }

    fn radius(&self, value: &f32) -> f64 {
        f64::from(*value)
    }
}

/// In a reference box of this size.
struct Lengths(Size);

impl Lengths {
    fn resolve(&self, value: &CssLength, basis: f32) -> f64 {
        f64::from(value.resolve(CSSPixelLength::new(basis)).px())
    }
}

impl Measure for Lengths {
    type Angle = style::values::computed::Angle;
    type Axis = CssLength;
    type Position = Position;
    type Length = CssLength;

    fn radians(&self, angle: &Self::Angle) -> f64 {
        f64::from(angle.radians())
    }

    fn axis(&self, value: &CssLength, vertical: bool) -> f64 {
        self.length(value, vertical)
    }

    fn position(&self, value: &Position) -> kurbo::Point {
        kurbo::Point::new(
            self.length(&value.horizontal, false),
            self.length(&value.vertical, true),
        )
    }

    fn length(&self, value: &CssLength, vertical: bool) -> f64 {
        let basis = if vertical {
            self.0.height
        } else {
            self.0.width
        };
        self.resolve(value, basis)
    }

    fn radius(&self, value: &CssLength) -> f64 {
        self.resolve(value, diagonal(self.0))
    }
}

/// What a percentage of neither side alone is taken of.
fn diagonal(size: Size) -> f32 {
    size.width.hypot(size.height) * std::f32::consts::FRAC_1_SQRT_2
}

/// A command with the values that `M` measures.
type CommandOf<M> = Command<
    <M as Measure>::Angle,
    <M as Measure>::Axis,
    <M as Measure>::Position,
    <M as Measure>::Length,
>;

/// The lines and curves of a path in absolute places.
fn outline<M: Measure>(commands: &[CommandOf<M>], measure: &M) -> Arc<[PathCommand]> {
    let to = |point: kurbo::Point| Point {
        x: point.x as f32,
        y: point.y as f32,
    };
    let by = |pair: &CoordinatePair<M::Length>| {
        Vec2::new(
            measure.length(&pair.x, false),
            measure.length(&pair.y, true),
        )
    };
    let mut path = Vec::with_capacity(commands.len());
    let mut start = kurbo::Point::ZERO;
    let mut at = kurbo::Point::ZERO;
    let mut closed = false;
    // The last control point, which a smooth curve goes on from.
    let mut cubic = None;
    let mut quad = None;
    for command in commands {
        let end = |point: &CommandEndPoint<M::Position, M::Length>| match point {
            CommandEndPoint::ToPosition(position) => measure.position(position),
            CommandEndPoint::ByCoordinate(pair) => at + by(pair),
        };
        let control = |point: &ControlPoint<M::Position, M::Length>, end: kurbo::Point| match point
        {
            ControlPoint::Absolute(position) => measure.position(position),
            ControlPoint::Relative(relative) => {
                let from = match relative.reference {
                    ControlReference::Start => at,
                    ControlReference::End => end,
                    ControlReference::Origin => kurbo::Point::ZERO,
                };
                from + by(&relative.coord)
            }
        };
        let axis = |end: &AxisEndPoint<M::Axis, M::Length>, from: f64, vertical| match end {
            AxisEndPoint::ToPosition(place) => measure.axis(place, vertical),
            AxisEndPoint::ByCoordinate(length) => from + measure.length(length, vertical),
        };
        // What follows a closed subpath without a move starts where that did.
        if std::mem::take(&mut closed) && !matches!(command, Command::Move { .. } | Command::Close)
        {
            path.push(PathCommand::Move(to(at)));
        }
        let (last_cubic, last_quad) = (cubic.take(), quad.take());
        let mirrored = |last: Option<kurbo::Point>| last.map_or(at, |last| at + (at - last));
        let next = match command {
            Command::Move { point } => {
                start = end(point);
                path.push(PathCommand::Move(to(start)));
                start
            }
            Command::Line { point } => {
                let end = end(point);
                path.push(PathCommand::Line(to(end)));
                end
            }
            Command::HLine { x } => {
                let end = kurbo::Point::new(axis(x, at.x, false), at.y);
                path.push(PathCommand::Line(to(end)));
                end
            }
            Command::VLine { y } => {
                let end = kurbo::Point::new(at.x, axis(y, at.y, true));
                path.push(PathCommand::Line(to(end)));
                end
            }
            Command::CubicCurve {
                point,
                control1,
                control2,
            } => {
                let end = end(point);
                let (first, second) = (control(control1, end), control(control2, end));
                cubic = Some(second);
                path.push(PathCommand::Cubic {
                    control1: to(first),
                    control2: to(second),
                    to: to(end),
                });
                end
            }
            Command::SmoothCubic { point, control2 } => {
                let end = end(point);
                let second = control(control2, end);
                cubic = Some(second);
                path.push(PathCommand::Cubic {
                    control1: to(mirrored(last_cubic)),
                    control2: to(second),
                    to: to(end),
                });
                end
            }
            Command::QuadCurve { point, control1 } => {
                let end = end(point);
                let control = control(control1, end);
                quad = Some(control);
                path.push(PathCommand::Quad {
                    control: to(control),
                    to: to(end),
                });
                end
            }
            Command::SmoothQuad { point } => {
                let end = end(point);
                let control = mirrored(last_quad);
                quad = Some(control);
                path.push(PathCommand::Quad {
                    control: to(control),
                    to: to(end),
                });
                end
            }
            Command::Arc {
                point,
                radii,
                arc_sweep,
                arc_size,
                rotate,
            } => {
                let end = end(point);
                let x = measure.radius(&radii.rx);
                let arc = Ellipse::from_svg_arc(&SvgArc {
                    from: at,
                    to: end,
                    radii: Vec2::new(x, radii.ry.as_ref().map_or(x, |ry| measure.radius(ry))),
                    x_rotation: measure.radians(rotate),
                    large_arc: *arc_size == ArcSize::Large,
                    sweep: *arc_sweep == ArcSweep::Cw,
                });
                match arc {
                    Some(arc) => arc.to_cubic_beziers(0.01, |first, second, end| {
                        path.push(PathCommand::Cubic {
                            control1: to(first),
                            control2: to(second),
                            to: to(end),
                        });
                    }),
                    // Without a radius it is a line.
                    None => path.push(PathCommand::Line(to(end))),
                }
                end
            }
            Command::Close => {
                path.push(PathCommand::Close);
                closed = true;
                start
            }
        };
        at = next;
    }
    path.into()
}

pub(crate) fn resolve(value: LengthPercentage, basis: f32) -> f32 {
    value.px + value.fraction * basis
}

fn center(position: &GenericPositionOrAuto<Position>) -> Position2D {
    match position {
        GenericPositionOrAuto::Position(position) => position2d(position),
        GenericPositionOrAuto::Auto => {
            let half = LengthPercentage {
                px: 0.0,
                fraction: 0.5,
            };
            Position2D { x: half, y: half }
        }
    }
}

fn distances(center: Position2D, size: Size) -> [[f32; 2]; 2] {
    let sides = |center, length| {
        let first = resolve(center, length).abs();
        let second = (length - resolve(center, length)).abs();
        [first.min(second), first.max(second)]
    };
    [sides(center.x, size.width), sides(center.y, size.height)]
}
