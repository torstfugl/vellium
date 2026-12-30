// SPDX-License-Identifier: MIT
//! `shape-outside`: what the lines beside a float go around.
use std::rc::Rc;

use style::values::{computed::basic_shape::ShapeOutside, generics::basic_shape::ShapeBox};
use taffy::{
    FloatShape,
    geometry::{Point, Rect, Size},
};
use vellium_types::fragment::{ClipShape, Position2D};

use crate::{
    Css,
    paint::{
        length_percentage, radius,
        shapes::{basic_shape, resolve},
    },
};

/// The edges of a float and the width that percentages in `shape-margin` are of.
pub(crate) struct FloatBox {
    /// The size of its border box.
    pub size: Size<f32>,
    pub margin: Rect<f32>,
    pub border: Rect<f32>,
    pub padding: Rect<f32>,
    pub around: f32,
}

/// Whether the lines beside a float go around something else than its margin box.
pub(crate) fn has_shape(css: &Css) -> bool {
    !matches!(css.get_box().shape_outside, ShapeOutside::None)
}

pub(crate) fn float_shape(css: &Css, float: &FloatBox) -> Option<Rc<FloatShape>> {
    let style = css.get_box();
    let (shape, reference) = match style.shape_outside {
        ShapeOutside::None | ShapeOutside::Image(_) => return None,
        ShapeOutside::Shape(ref shape, reference) => (Some(shape), reference),
        ShapeOutside::Box(reference) => (None, reference),
    };
    let around = resolve(length_percentage(&style.shape_margin.0), float.around);
    let place = float.reference_box(reference);
    let size = Size {
        width: (place.right - place.left).max(0.0),
        height: (place.bottom - place.top).max(0.0),
    };
    let at = |point: &Position2D| Point {
        x: place.left + resolve(point.x, size.width),
        y: place.top + resolve(point.y, size.height),
    };
    let extent = |value: &Position2D| Size {
        width: resolve(value.x, size.width).max(0.0),
        height: resolve(value.y, size.height).max(0.0),
    };
    let Some(shape) = shape else {
        // As in Chromium, whatever box it is has the corners of `border-radius`.
        let border = css.get_border();
        let radii = [
            &border.border_top_left_radius,
            &border.border_top_right_radius,
            &border.border_bottom_right_radius,
            &border.border_bottom_left_radius,
        ];
        let radii = radii.map(|value| extent(&radius(value)));
        return Some(Rc::new(rounded(place, radii, around)));
    };
    let css_size = vellium_types::Size {
        width: size.width,
        height: size.height,
    };
    let shape = match basic_shape(shape, css_size) {
        ClipShape::Inset { edges, radii } => {
            let left = place.left + resolve(edges.left, size.width);
            let top = place.top + resolve(edges.top, size.height);
            let rect = Rect {
                left,
                right: (place.right - resolve(edges.right, size.width)).max(left),
                top,
                bottom: (place.bottom - resolve(edges.bottom, size.height)).max(top),
            };
            rounded(rect, radii.map(|radius| extent(&radius)), around)
        }
        ClipShape::Ellipse { center, radii } => FloatShape::Ellipse {
            center: at(&center),
            radii: extent(&radii).map(|radius| radius + around),
        },
        ClipShape::Polygon { points, .. } => FloatShape::Polygon {
            points: corners(points.iter().map(at).collect()),
            margin: around,
        },
        ClipShape::Box | ClipShape::Path { .. } => return None,
    };
    Some(Rc::new(shape))
}

/// The corners of a polygon. As in Chromium, points that are on the line from the
/// one before to the one after are none, and without three there is no shape.
fn corners(points: Vec<Point<f32>>) -> Vec<Point<f32>> {
    let is_on_line = |a: Point<f32>, b: Point<f32>, c: Point<f32>| {
        (b.x - a.x) * (c.y - a.y) == (c.x - a.x) * (b.y - a.y)
    };
    let mut kept: Vec<Point<f32>> = Vec::new();
    for (index, &point) in points.iter().enumerate() {
        let next = points[(index + 1) % points.len()];
        let is_corner = kept
            .last()
            .is_none_or(|&last| last != point && !is_on_line(last, point, next));
        if is_corner {
            kept.push(point);
        }
    }
    if kept.len() > 3 && is_on_line(kept[kept.len() - 1], kept[0], kept[1]) {
        kept.remove(0);
    }
    if kept.len() < 3 {
        kept.clear();
    }
    kept
}

impl FloatBox {
    /// One of its boxes, in the space of its margin box.
    fn reference_box(&self, reference: ShapeBox) -> Rect<f32> {
        let whole = self.size + self.margin.sum_axes();
        let inset = match reference {
            ShapeBox::MarginBox => Rect::ZERO,
            ShapeBox::BorderBox => self.margin,
            ShapeBox::PaddingBox => self.margin + self.border,
            ShapeBox::ContentBox => self.margin + self.border + self.padding,
        };
        Rect {
            left: inset.left,
            right: whole.width - inset.right,
            top: inset.top,
            bottom: whole.height - inset.bottom,
        }
    }
}

/// A rectangle and what is around it as far as `shape-margin` says. Corners that
/// have no room beside each other get smaller.
fn rounded(rect: Rect<f32>, radii: [Size<f32>; 4], around: f32) -> FloatShape {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let sides = [
        (radii[0].width + radii[1].width, width),
        (radii[3].width + radii[2].width, width),
        (radii[0].height + radii[3].height, height),
        (radii[1].height + radii[2].height, height),
    ];
    let scale = sides
        .into_iter()
        .filter(|&(sum, room)| sum > room)
        .map(|(sum, room)| room / sum)
        .fold(1.0, f32::min);
    FloatShape::Rounded {
        rect: Rect {
            left: rect.left - around,
            right: rect.right + around,
            top: rect.top - around,
            bottom: rect.bottom + around,
        },
        radii: radii.map(|radius| radius.map(|radius| radius * scale + around)),
    }
}
