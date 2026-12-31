// SPDX-License-Identifier: MIT
//! The shapes of underlines and the other lines on text, as Chromium draws
//! them.

use kurbo::{BezPath, Circle, PathEl, Point, Shape as _, Stroke, StrokeOpts};
use vellium_types::{
    Rect,
    fragment::{DecorationSpan, DecorationStyle},
};

/// One thing to fill, its bounds without a path. It has no clip, because text
/// doesn't add any nodes to the property trees.
#[derive(Debug)]
pub(crate) struct Part {
    pub bounds: Rect,
    pub path: Option<BezPath>,
}

/// A line that would have more dots, dashes or waves than this is solid.
const MOST_PIECES: f64 = 200_000.0;

/// How far a curve can be off, which is less than a pixel but for huge lines.
fn accuracy(thickness: f32) -> f64 {
    (f64::from(thickness) * 1e-5).max(0.05)
}

pub(crate) fn parts(line: &DecorationSpan) -> Vec<Part> {
    let [start, end] = line.x;
    let thickness = line.thickness;
    let [mut top, mut bottom] = line.band();
    if matches!(
        line.style,
        DecorationStyle::Dotted | DecorationStyle::Dashed
    ) {
        // They are drawn around a middle on whole or half pixels.
        (top, bottom) = (top - 1.0, bottom + 1.0);
    }
    let area = |[left, right]: [f32; 2]| Rect::new(left, top, right - left, bottom - top);
    let whole = |path| Part {
        bounds: area(line.x),
        path: Some(path),
    };
    let kept = kept(line);
    let length = f64::from(end) - f64::from(start);
    let too_many = |step: f64| length.is_nan() || length > MOST_PIECES * step;
    // A thicker line takes more points for each of its curves than one of this size.
    let turns = |size: f32| f64::from((thickness / size).clamp(1.0, 5000.0)).sqrt();
    let solid = DecorationSpan {
        style: DecorationStyle::Solid,
        gaps: Box::default(),
        ..*line
    };
    // Dashes and gaps have whole lengths, unlike the line's height.
    let unit = thickness.round().max(1.0);
    match line.style {
        DecorationStyle::Solid | DecorationStyle::Double => {
            let double = line.style == DecorationStyle::Double;
            let rows = [Some(line.y), double.then(|| line.y + line.second())];
            let rows = rows.into_iter().flatten();
            let part = |y, [left, right]: [f32; 2]| Part {
                bounds: Rect::new(left, y, right - left, thickness.floor().max(1.0)),
                path: None,
            };
            rows.flat_map(|y| kept.iter().map(move |&x| part(y, x)))
                .collect()
        }
        DecorationStyle::Dotted if unit > 3.0 => {
            let step = (best_gap(end - start, unit, unit) + unit - 0.01).max(1.0);
            if too_many(f64::from(step) / turns(4.0)) {
                return parts(&solid);
            }
            let radius = f64::from(thickness / 2.0);
            let accuracy = accuracy(thickness);
            let middle = f64::from(middle(line));
            let mut path = BezPath::new();
            let mut x = f64::from(start);
            while x + f64::from(thickness) <= f64::from(end) + 0.5 {
                let dot = Circle::new((x + radius, middle), radius);
                path.extend(dot.path_elements(accuracy));
                x += f64::from(step);
            }
            vec![whole(cut(path, &kept, accuracy))]
        }
        DecorationStyle::Dotted | DecorationStyle::Dashed => {
            let [dash, gap] = if line.style == DecorationStyle::Dotted {
                [unit, unit]
            } else if unit >= 3.0 {
                [unit * 2.0, unit]
            } else {
                [unit * 3.0, unit * 2.0]
            };
            let gap = if line.style == DecorationStyle::Dotted {
                gap
            } else {
                best_gap(end - start, dash, gap)
            };
            let step = (dash + gap).max(1.0);
            if too_many(step.into()) {
                return parts(&solid);
            }
            let top = middle(line) - thickness / 2.0;
            let mut path = BezPath::new();
            let [start, step, dash] = [start, step, dash].map(f64::from);
            for [left, right] in kept.iter().map(|kept| kept.map(f64::from)) {
                let mut x = start + ((left - start) / step).floor() * step;
                while x < right {
                    let [from, to] = [x.max(left), (x + dash).min(right)].map(|x| x as f32);
                    if from < to {
                        let dash = Rect::new(from, top, to - from, thickness);
                        path.extend(rect(dash).path_elements(0.1));
                    }
                    x += step;
                }
            }
            vec![whole(path)]
        }
        DecorationStyle::Wavy => {
            let wave = line.wave();
            let [center, step, reach] = [wave.center, wave.step, wave.reach].map(f64::from);
            let points = (1.0 + turns(1.0)) / 2.0;
            if too_many(step / points) {
                return parts(&solid);
            }
            let mut path = BezPath::new();
            // One more wave on both sides, so that the ends are cut upright.
            let mut x = f64::from(start) - 2.0 * step;
            path.move_to((x, center));
            while x < f64::from(end) + step {
                path.curve_to(
                    (x + step, center + reach),
                    (x + step, center - reach),
                    (x + 2.0 * step, center),
                );
                x += 2.0 * step;
            }
            let stroke = Stroke::new(thickness.max(1.0).into());
            let accuracy = accuracy(thickness);
            let outline = kurbo::stroke(path, &stroke, &StrokeOpts::default(), accuracy);
            vec![whole(cut(outline, &kept, accuracy))]
        }
    }
}

/// The parts of a shape that are between the gaps.
fn cut(path: BezPath, kept: &[[f32; 2]], accuracy: f64) -> BezPath {
    let mut contours: Vec<Vec<Point>> = Vec::new();
    kurbo::flatten(path, accuracy, |element| match element {
        PathEl::MoveTo(point) => contours.push(vec![point]),
        PathEl::LineTo(point) => contours.last_mut().expect("a start").push(point),
        _ => {}
    });
    let mut result = BezPath::new();
    for &[left, right] in kept {
        for contour in &contours {
            let inside = half(contour, |x| x - f64::from(left));
            let inside = half(&inside, |x| f64::from(right) - x);
            let mut points = inside.into_iter();
            if let Some(first) = points.next() {
                result.move_to(first);
                points.for_each(|point| result.line_to(point));
                result.close_path();
            }
        }
    }
    result
}

/// The part of a polygon where `depth` of its x is not negative.
fn half(polygon: &[Point], depth: impl Fn(f64) -> f64) -> Vec<Point> {
    let mut result = Vec::with_capacity(polygon.len());
    let Some(mut from) = polygon.last().copied() else {
        return result;
    };
    for &to in polygon {
        let (a, b) = (depth(from.x), depth(to.x));
        if (a < 0.0) != (b < 0.0) {
            result.push(from.lerp(to, a / (a - b)));
        }
        if b >= 0.0 {
            result.push(to);
        }
        from = to;
    }
    result
}

/// The middle of a dotted or dashed line, which is not always half its
/// thickness below its top.
fn middle(line: &DecorationSpan) -> f32 {
    let odd = line.thickness.round() % 2.0 == 1.0;
    let half = (line.thickness / 2.0).max(0.5);
    (line.y + half).floor() + if odd { 0.5 } else { 0.0 }
}

fn rect(rect: Rect) -> kurbo::Rect {
    kurbo::Rect::new(
        rect.origin.x.into(),
        rect.origin.y.into(),
        rect.max_x().into(),
        rect.max_y().into(),
    )
}

/// The pieces of the line between its gaps.
fn kept(line: &DecorationSpan) -> Vec<[f32; 2]> {
    let mut from = line.x[0];
    let mut kept = Vec::with_capacity(line.gaps.len() + 1);
    for &[start, end] in &line.gaps {
        kept.push([from, start]);
        from = end;
    }
    kept.push([from, line.x[1]]);
    kept.retain(|[start, end]| start < end);
    kept
}

/// The gap nearest to `gap` with which the line ends in a whole dash.
fn best_gap(length: f32, dash: f32, gap: f32) -> f32 {
    let fewer = ((length + gap) / (dash + gap)).floor();
    let with = |dashes: f32| (length - dashes * dash) / (dashes - 1.0);
    if fewer < 1.0 {
        return gap;
    }
    let more = with(fewer + 1.0);
    if fewer < 2.0 {
        return if more > 0.0 { more } else { gap };
    }
    let fewer = with(fewer);
    if more <= 0.0 || (fewer - gap).abs() < (more - gap).abs() {
        fewer
    } else {
        more
    }
}

#[cfg(test)]
mod tests {
    use vellium_types::fragment::{DecorationKind, PaintColor};

    use super::*;

    fn line(style: DecorationStyle, thickness: f32, gaps: &[[f32; 2]]) -> DecorationSpan {
        DecorationSpan {
            x: [2.0, 153.1875],
            y: 42.0,
            thickness,
            style,
            color: PaintColor::BLACK,
            kind: DecorationKind::Underline,
            gaps: gaps.into(),
        }
    }

    #[test]
    fn dashes_fit_the_line_as_in_chromium() {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "{a} {b}");
        near(best_gap(151.1875, 3.0, 2.0), 1.94);
        near(best_gap(151.1875, 6.0, 4.0), 3.68);
        near(best_gap(151.1875, 6.0, 3.0), 3.07);
        near(best_gap(151.1875, 4.0, 4.0), 4.18);
        near(best_gap(3.0, 6.0, 3.0), 3.0);
    }

    #[test]
    fn lines_stop_at_their_gaps() {
        let gaps = [[2.0, 10.0], [50.0, 60.0]];
        let kept = [[10.0, 50.0], [60.0, 153.1875]];
        let spans = |style| -> Vec<_> {
            let parts = parts(&line(style, 2.0, &gaps));
            let span = |part: &Part| {
                let x = [part.bounds.origin.x, part.bounds.max_x()];
                (x, part.bounds.origin.y)
            };
            parts.iter().map(span).collect()
        };
        assert_eq!(
            spans(DecorationStyle::Solid),
            kept.map(|x| (x, 42.0)).to_vec()
        );
        let double = [42.0, 45.0].map(|y| kept.map(|x| (x, y))).concat();
        assert_eq!(spans(DecorationStyle::Double), double);
        for (style, thickness) in [
            (DecorationStyle::Dotted, 2.0),
            (DecorationStyle::Dotted, 5.0),
            (DecorationStyle::Dashed, 2.0),
            (DecorationStyle::Wavy, 2.0),
        ] {
            let parts = parts(&line(style, thickness, &gaps));
            let path = parts[0].path.as_ref().unwrap();
            assert!(path.area().abs() > 40.0);
            assert!(path.elements().iter().all(|part| {
                part.end_point().is_none_or(|point| {
                    kept.iter()
                        .any(|x| (f64::from(x[0])..=f64::from(x[1])).contains(&point.x))
                })
            }));
        }
    }

    #[test]
    fn a_long_line_has_a_path_of_limited_size() {
        for style in [
            DecorationStyle::Dotted,
            DecorationStyle::Dashed,
            DecorationStyle::Wavy,
        ] {
            for thickness in [1.0, 3.0, 4.0, 30.0, 1000.0, 1e5, 1e7] {
                for length in [1e4, 1e6, 1e8, 4e9] {
                    let line = DecorationSpan {
                        x: [0.0, length],
                        ..line(style, thickness, &[])
                    };
                    let parts = parts(&line);
                    let paths = parts.iter().flat_map(|part| &part.path);
                    let most = paths.map(|path| path.elements().len()).max();
                    let most = most.unwrap_or(0);
                    assert!(most < 3_000_000, "{most} for {thickness} and {length}");
                }
            }
        }
    }

    #[test]
    fn a_wave_has_the_size_it_has_in_chromium() {
        for (thickness, length, top, bottom) in [
            (1.0, 7.0, 42.7, 46.3),
            (2.0, 11.0, 42.3, 48.7),
            (3.0, 15.0, 41.97, 51.03),
        ] {
            let line = line(DecorationStyle::Wavy, thickness, &[]);
            assert_eq!(line.wave().step * 2.0, length);
            let band = line.band();
            assert!((band[0] - top).abs() < 0.05 && (band[1] - bottom).abs() < 0.05);
        }
    }
}
