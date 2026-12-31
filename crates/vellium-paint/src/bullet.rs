// SPDX-License-Identifier: MIT
//! The bullets of list items, which Chromium draws as shapes and not as text.
use std::sync::Arc;

use kurbo::Shape;
use vellium_types::{Point, Rect, Size, fragment::BulletShape};

use crate::{FillRule, PaintColor, PathBrush, PathPaint, Primitive, RoundedRect};

/// The width of the line of a circle.
const LINE: f64 = 1.0;

pub(crate) fn primitive(shape: BulletShape, exact: Rect, color: PaintColor) -> Primitive {
    let rect = snapped(exact);
    let Size { width, height } = rect.size;
    let filled = |radius: f32| Primitive::RoundedRect {
        shape: RoundedRect::new(
            rect,
            [Size {
                width: radius,
                height: radius,
            }; 4],
        ),
        color,
    };
    // A triangle stands on the baseline, which is at a whole pixel.
    let foot = (exact.max_y() + 0.5).floor();
    let exact = Rect {
        origin: Point {
            x: exact.origin.x,
            y: foot - exact.size.height,
        },
        size: exact.size,
    };
    let triangle = |corners: [[f32; 2]; 3]| {
        let mut path = kurbo::BezPath::new();
        for (index, [x, y]) in corners.into_iter().enumerate() {
            let to = (
                f64::from(exact.origin.x + x * exact.size.width),
                f64::from(exact.origin.y + y * exact.size.height),
            );
            match index {
                0 => path.move_to(to),
                _ => path.line_to(to),
            }
        }
        path.close_path();
        Primitive::Path(PathPaint {
            path: Arc::new(path),
            fill: Some((PathBrush::Color(color), FillRule::NonZero)),
            stroke: None,
        })
    };
    match shape {
        BulletShape::Disc => filled(width / 2.0),
        BulletShape::Square => filled(0.0),
        BulletShape::Circle => {
            let center = (
                f64::from(rect.origin.x + width / 2.0),
                f64::from(rect.origin.y + height / 2.0),
            );
            let circle = kurbo::Circle::new(center, f64::from(width) / 2.0);
            Primitive::Path(PathPaint {
                path: Arc::new(circle.to_path(0.01)),
                fill: None,
                stroke: Some((PathBrush::Color(color), kurbo::Stroke::new(LINE))),
            })
        }
        BulletShape::Down => triangle([[0.0, 0.07], [0.5, 0.93], [1.0, 0.07]]),
        BulletShape::Left => triangle([[1.0, 0.0], [0.14, 0.5], [1.0, 1.0]]),
        BulletShape::Right => triangle([[0.0, 0.0], [0.86, 0.5], [0.0, 1.0]]),
    }
}

/// The rect at the nearest whole pixels of the page, as Chromium draws it.
fn snapped(rect: Rect) -> Rect {
    let near = |edge: f32| (edge + 0.5).floor();
    let (x, y) = (near(rect.origin.x), near(rect.origin.y));
    Rect {
        origin: Point { x, y },
        size: Size {
            width: near(rect.max_x()) - x,
            height: near(rect.max_y()) - y,
        },
    }
}
