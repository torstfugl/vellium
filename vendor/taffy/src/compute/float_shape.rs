// SPDX-License-Identifier: MIT
//! Vellium: the shape of a float, which `shape-outside` gives it for the lines beside it

use crate::geometry::{Point, Rect, Size};
use crate::sys::Vec;

/// A shape in the space of the margin box of a float, whose top left corner is at the origin. The
/// `shape-margin` is part of it.
#[derive(Debug, Clone, PartialEq)]
pub enum FloatShape {
    /// An ellipse around a point
    Ellipse {
        /// Its center
        center: Point<f32>,
        /// Half of its width and height
        radii: Size<f32>,
    },
    /// A rectangle with round corners
    Rounded {
        /// Its edges
        rect: Rect<f32>,
        /// Those of the top left, top right, bottom right and bottom left corner
        radii: [Size<f32>; 4],
    },
    /// The lines between some points, and what is near them
    Polygon {
        /// The points
        points: Vec<Point<f32>>,
        /// How far around the lines it goes
        margin: f32,
    },
    /// Rows of a pixel each
    Rows {
        /// The top left corner
        origin: Point<f32>,
        /// The left and right end of what is in each row
        rows: Vec<Option<[f32; 2]>>,
    },
}

/// The left and right end of some part of a shape
type Span = [f32; 2];

/// Adds another part
fn unite(all: &mut Option<Span>, part: Option<Span>) {
    if let Some([left, right]) = part {
        *all = Some(all.map_or([left, right], |all| [all[0].min(left), all[1].max(right)]));
    }
}

/// How far the edge of an ellipse is to the side of its center, this far above or below it
fn half_width(radii: Size<f32>, from_center: f32) -> f32 {
    radii.width * (1.0 - (from_center / radii.height).powi(2)).max(0.0).sqrt()
}

/// The widest part of an ellipse between two heights
fn ellipse_between(center: Point<f32>, radii: Size<f32>, top: f32, bottom: f32) -> Option<Span> {
    let is_empty = radii.width <= 0.0 || radii.height <= 0.0;
    if is_empty || bottom < center.y - radii.height || top >= center.y + radii.height {
        return None;
    }
    let half = half_width(radii, center.y.clamp(top, bottom) - center.y);
    Some([center.x - half, center.x + half])
}

/// The part of a line between two heights
fn line_between(from: Point<f32>, to: Point<f32>, top: f32, bottom: f32) -> Option<Span> {
    let (high, low) = if from.y <= to.y { (from, to) } else { (to, from) };
    if low.y < top || high.y > bottom {
        return None;
    }
    let x_at = |y: f32| high.x + (low.x - high.x) * ((y - high.y) / (low.y - high.y)).clamp(0.0, 1.0);
    let ends = [
        if high.y < top { x_at(top) } else { high.x },
        if low.y > bottom { x_at(bottom) } else { low.x },
    ];
    Some([ends[0].min(ends[1]), ends[0].max(ends[1])])
}

impl FloatShape {
    /// Its highest and lowest place
    fn ends(&self) -> Span {
        match self {
            Self::Ellipse { center, radii } => [center.y - radii.height, center.y + radii.height],
            Self::Rounded { rect, .. } => [rect.top, rect.bottom],
            Self::Rows { origin, rows } => [origin.y, origin.y + rows.len() as f32],
            Self::Polygon { points, margin } => {
                let ys = points.iter().map(|point| point.y);
                let ends = ys.fold([f32::INFINITY, f32::NEG_INFINITY], |[top, bottom], y| [top.min(y), bottom.max(y)]);
                [ends[0] - margin, ends[1] + margin]
            }
        }
    }

    /// The left and right end of what is between two heights
    pub(super) fn between(&self, top: f32, bottom: f32) -> Option<Span> {
        let [start, end] = self.ends();
        if start >= end || top >= end || bottom < start || bottom == start && top < bottom {
            return None;
        }
        // Chromium has them as multiples of 1/64.
        let span = self.widest(top, bottom)?;
        Some(span.map(|x| (x * 64.0).trunc() / 64.0))
    }

    /// The left and right end of what is between two heights that it reaches
    fn widest(&self, top: f32, bottom: f32) -> Option<Span> {
        match self {
            Self::Ellipse { center, radii } => ellipse_between(*center, *radii, top, bottom),
            Self::Rounded { rect, radii } => {
                if rect.right <= rect.left {
                    return None;
                }
                let inset = |above: Size<f32>, below: Size<f32>| {
                    let (first, last) = (rect.top + above.height, rect.bottom - below.height);
                    let (corner, from_center) = if bottom < first {
                        (above, first - bottom)
                    } else if top > last {
                        (below, top - last)
                    } else {
                        return 0.0;
                    };
                    corner.width - half_width(corner, from_center)
                };
                Some([rect.left + inset(radii[0], radii[3]), rect.right - inset(radii[1], radii[2])])
            }
            Self::Rows { origin, rows } => {
                let row = |y: f32| ((y - origin.y).max(0.0) as usize).min(rows.len());
                let mut all = None;
                let (first, last) = (row(top), row(bottom));
                for &part in &rows[first..last.max(first + 1).min(rows.len())] {
                    unite(&mut all, part);
                }
                // As in Chromium, empty rows between others are at the start.
                Some(all.unwrap_or([0.0; 2]).map(|x| x + origin.x))
            }
            Self::Polygon { points, margin } => {
                let mut all = None;
                let around = Size { width: *margin, height: *margin };
                for (index, &from) in points.iter().enumerate() {
                    let to = points[(index + 1) % points.len()];
                    let length = (to.x - from.x).hypot(to.y - from.y);
                    if *margin <= 0.0 || length == 0.0 {
                        unite(&mut all, line_between(from, to, top, bottom));
                    } else {
                        let (x, y) = ((to.y - from.y) / length * margin, (from.x - to.x) / length * margin);
                        for side in [1.0, -1.0] {
                            let moved = |point: Point<f32>| Point { x: point.x + x * side, y: point.y + y * side };
                            unite(&mut all, line_between(moved(from), moved(to), top, bottom));
                        }
                    }
                    unite(&mut all, ellipse_between(from, around, top, bottom));
                }
                all
            }
        }
    }
}
