// SPDX-License-Identifier: MIT
//! What shows of shapes with extreme sizes. Vello works with 32-bit floats and
//! splits all of a curve, so a shape of a million pixels or with a million
//! dashes would take the GPU seconds and all of its buffers. What is far from
//! the part that shows is cut off before.

use vello::kurbo::{
    self, Affine, BezPath, CubicBez, ParamCurveArclen, PathEl, Point, Rect, Shape, Stroke,
};

/// How far from what shows a shape may reach, in pixels, to be left as it is.
const REACH: f64 = 32768.0;
/// More dashes than this are left out where they do not show.
const DASHES: f64 = 10_000.0;
/// Of more that show, each stands for several, which are thinner than a pixel.
const SHOWN_DASHES: f64 = 100_000.0;
/// How far a line can be from its curve, in pixels.
const FLAT: f64 = 0.05;
/// How often a curve can be split. It has a line for the smallest `f64` then.
const DEPTH: u32 = 48;

/// The part of a shape in the pixels `seen`, filled or with a stroke, as a path
/// of lines in pixels to fill with the same rule, or a stroke's with
/// [`Fill::NonZero`](vello::peniko::Fill::NonZero). None for the usual shape,
/// which Vello can draw as it is.
pub fn within(
    shape: &impl Shape,
    stroke: Option<&Stroke>,
    matrix: Affine,
    seen: Rect,
) -> Option<BezPath> {
    cut_shape(shape, stroke, matrix, seen, REACH, DASHES)
}

fn cut_shape(
    shape: &impl Shape,
    stroke: Option<&Stroke>,
    matrix: Affine,
    seen: Rect,
    reach: f64,
    most_dashes: f64,
) -> Option<BezPath> {
    let bounds = control_box(shape);
    let near = seen.inflate(reach, reach);
    let reach = stroke.map_or(0.0, |stroke| {
        stroke.width * 0.5 * stroke.miter_limit.max(std::f64::consts::SQRT_2)
    });
    let device = matrix.transform_rect_bbox(bounds.inflate(reach, reach));
    let holds = near.x0 <= device.x0
        && near.y0 <= device.y0
        && near.x1 >= device.x1
        && near.y1 >= device.y1;
    if holds && stroke.is_none_or(|stroke| dashes(shape, stroke) <= most_dashes) {
        return None;
    }
    if !bounds.is_finite() || !matrix.is_finite() || !device.is_finite() {
        return Some(BezPath::new());
    }
    // The edges of what is cut off are beside what shows.
    let cut = seen.inflate(2.0, 2.0);
    let Some(stroke) = stroke else {
        return Some(cut_lines(lines(shape, matrix, cut), cut));
    };
    if matrix.determinant() == 0.0 {
        return Some(BezPath::new());
    }
    let inverse = matrix.inverse();
    let around = inverse.transform_rect_bbox(cut).inflate(reach, reach);
    if !around.is_finite() {
        return Some(BezPath::new());
    }
    let [a, b, c, d, ..] = matrix.as_coeffs();
    let scale = a.hypot(b).max(c.hypot(d));
    // A huge stroke would take many lines and curves to be as exact.
    let flat = (FLAT / scale).max(stroke.width * 1e-7);
    let centre = shown_dashes(shape, stroke, around, flat);
    let line = Stroke {
        dash_pattern: Default::default(),
        ..stroke.clone()
    };
    let outline = kurbo::stroke(centre, &line, &Default::default(), flat);
    Some(cut_lines(lines(&outline, matrix, cut), cut))
}

/// The box around the points of a path, and not the one around its curves,
/// which takes longer to find.
fn control_box(shape: &impl Shape) -> Rect {
    let mut bounds: Option<Rect> = None;
    let mut add = |point: Point| {
        // A box with one point that is not a number would seem to be without it.
        let point = if point.is_finite() {
            point
        } else {
            Point::new(f64::INFINITY, f64::INFINITY)
        };
        bounds = Some(match bounds {
            Some(bounds) => bounds.union_pt(point),
            None => Rect::from_points(point, point),
        });
    };
    for element in shape.path_elements(FLAT) {
        match element {
            PathEl::MoveTo(to) | PathEl::LineTo(to) => add(to),
            PathEl::QuadTo(control, to) => [control, to].into_iter().for_each(&mut add),
            PathEl::CurveTo(first, second, to) => {
                [first, second, to].into_iter().for_each(&mut add);
            }
            PathEl::ClosePath => {}
        }
    }
    bounds.unwrap_or_default()
}

/// The curves and lines of a path, each with whether it closes a contour, and
/// `None` before the first of each contour.
fn segments(shape: &impl Shape) -> impl Iterator<Item = Option<(CubicBez, bool)>> {
    let mut start = Point::ORIGIN;
    let mut at = Point::ORIGIN;
    shape.path_elements(FLAT).map(move |element| {
        let from = at;
        let line =
            |to: Point| CubicBez::new(from, from.lerp(to, 1.0 / 3.0), from.lerp(to, 2.0 / 3.0), to);
        let (curve, closes) = match element {
            PathEl::MoveTo(to) => {
                (start, at) = (to, to);
                return None;
            }
            PathEl::LineTo(to) => (line(to), false),
            PathEl::QuadTo(control, to) => (
                CubicBez::new(
                    from,
                    from.lerp(control, 2.0 / 3.0),
                    to.lerp(control, 2.0 / 3.0),
                    to,
                ),
                false,
            ),
            PathEl::CurveTo(first, second, to) => (CubicBez::new(from, first, second, to), false),
            PathEl::ClosePath => (line(start), true),
        };
        at = curve.p3;
        Some((curve, closes))
    })
}

/// Splits a curve into lines, but for what is all on one side of `seen`, which
/// one line stands for. Gives the end of each line, and whether it shows.
fn split(
    curve: CubicBez,
    seen: Rect,
    flat: f64,
    depth: u32,
    line: &mut impl FnMut(CubicBez, bool),
) {
    let CubicBez { p0, p1, p2, p3 } = curve;
    let all = [p0, p1, p2, p3];
    let beside = all.iter().all(|p| p.x < seen.x0)
        || all.iter().all(|p| p.x > seen.x1)
        || all.iter().all(|p| p.y < seen.y0)
        || all.iter().all(|p| p.y > seen.y1);
    let off = |p: Point, at: f64| (p - p0.lerp(p3, at)).hypot();
    // Far out not even an `f64` can tell more places apart.
    let far = p0.x.abs().max(p0.y.abs()).max(p3.x.abs()).max(p3.y.abs());
    let flat = flat.max(far * 1e-12);
    if beside || depth == 0 || off(p1, 1.0 / 3.0).max(off(p2, 2.0 / 3.0)) <= flat {
        line(curve, !beside);
        return;
    }
    let [a, b, c] = [p0.midpoint(p1), p1.midpoint(p2), p2.midpoint(p3)];
    let [d, e] = [a.midpoint(b), b.midpoint(c)];
    let middle = d.midpoint(e);
    split(CubicBez::new(p0, a, d, middle), seen, flat, depth - 1, line);
    split(CubicBez::new(middle, e, c, p3), seen, flat, depth - 1, line);
}

/// The contours of a filled shape as lines, right where they show.
fn lines(shape: &impl Shape, matrix: Affine, seen: Rect) -> Vec<Vec<Point>> {
    let mut contours: Vec<Vec<Point>> = Vec::new();
    let mut open = false;
    for segment in segments(shape) {
        let Some((curve, _)) = segment else {
            open = false;
            continue;
        };
        let curve = matrix * curve;
        if !std::mem::replace(&mut open, true) {
            contours.push(vec![curve.p0]);
        }
        let contour = contours.last_mut().expect("an open contour");
        split(curve, seen, FLAT, DEPTH, &mut |line, _| {
            contour.push(line.p3);
        });
    }
    contours
}

/// Cuts contours to a box. Along its edges they go as they would beyond it, so
/// that the winding inside stays.
fn cut_lines(contours: Vec<Vec<Point>>, to: Rect) -> BezPath {
    let mut path = BezPath::new();
    for mut contour in contours {
        for (axis, edge, sign) in [
            (0, to.x0, 1.0),
            (0, to.x1, -1.0),
            (1, to.y0, 1.0),
            (1, to.y1, -1.0),
        ] {
            let along = |p: Point| if axis == 0 { p.x } else { p.y };
            let inside = |p: Point| (along(p) - edge) * sign >= 0.0;
            if contour.iter().all(|&point| inside(point)) {
                continue;
            }
            let mut kept = Vec::with_capacity(contour.len());
            let Some(&last) = contour.last() else {
                break;
            };
            let mut from = last;
            for &point in &contour {
                if inside(from) != inside(point) {
                    kept.push(crossing(from, point, axis, edge));
                }
                if inside(point) {
                    kept.push(point);
                }
                from = point;
            }
            contour = kept;
        }
        if contour.len() < 3 {
            continue;
        }
        path.move_to(contour[0]);
        contour[1..].iter().for_each(|&point| path.line_to(point));
        path.close_path();
    }
    path
}

/// At least how many dashes a stroke has.
fn dashes(shape: &impl Shape, stroke: &Stroke) -> f64 {
    if stroke.dash_pattern.is_empty() {
        return 0.0;
    }
    let period: f64 = stroke.dash_pattern.iter().sum();
    let length: f64 = segments(shape)
        .flatten()
        .map(|(curve, _)| length(curve))
        .sum();
    length / period * stroke.dash_pattern.len() as f64 / 2.0
}

/// About how long a curve is.
fn length(CubicBez { p0, p1, p2, p3 }: CubicBez) -> f64 {
    let [chord, around] = [
        (p3 - p0).hypot(),
        (p1 - p0).hypot() + (p2 - p1).hypot() + (p3 - p2).hypot(),
    ];
    (chord + around) / 2.0
}

/// Where a dash pattern is.
struct Pattern<'a> {
    parts: &'a [f64],
    period: f64,
    /// Each part of the pattern is this many times as long.
    by: f64,
    part: usize,
    left: f64,
}

impl<'a> Pattern<'a> {
    fn new(parts: &'a [f64], offset: f64, by: f64) -> Self {
        let mut pattern = Self {
            parts,
            period: parts.iter().sum::<f64>() * by,
            by,
            part: 0,
            left: parts[0] * by,
        };
        let start = offset.rem_euclid(pattern.period / by) * by;
        pattern.go(start);
        pattern
    }

    fn is_dash(&self) -> bool {
        self.part.is_multiple_of(2)
    }

    fn next(&mut self) {
        self.part = (self.part + 1) % self.parts.len();
        self.left = self.parts[self.part] * self.by;
    }

    /// Adds the dashes of a line, and goes on to its end.
    fn dash(&mut self, from: Point, to: Point, path: &mut BezPath) {
        let length = (to - from).hypot();
        let mut place = 0.0;
        while place < length {
            let end = (place + self.left).min(length);
            let point = from.lerp(to, end / length);
            if self.is_dash() {
                path.line_to(point);
            } else {
                path.move_to(point);
            }
            self.left -= end - place;
            if self.left <= 0.0 || end == place {
                self.next();
            }
            place = end;
        }
    }

    /// Goes on by a length, whole periods of which change nothing.
    fn go(&mut self, by: f64) {
        let mut by = by % self.period;
        while by >= self.left {
            by -= self.left;
            self.next();
            // Rounding can leave a rest for each of the parts.
            if by <= 0.0 {
                return;
            }
        }
        self.left -= by;
    }
}

/// The lines of a contour that show, each with how far along it is.
#[derive(Default)]
struct Shown {
    lines: Vec<(f64, Point, Point)>,
    closed: bool,
}

/// The middle line of the dashes that show, or of the whole stroke if it has
/// none.
fn shown_dashes(shape: &impl Shape, stroke: &Stroke, seen: Rect, flat: f64) -> BezPath {
    let mut contours: Vec<Shown> = Vec::new();
    let mut along = 0.0;
    for segment in segments(shape) {
        let next = segment.is_none() || contours.last().is_none_or(|last| last.closed);
        if next {
            contours.push(Shown::default());
            along = 0.0;
        }
        let (Some((curve, closes)), Some(contour)) = (segment, contours.last_mut()) else {
            continue;
        };
        split(curve, seen, flat, DEPTH, &mut |line, shows| {
            if shows && let Some([from, to]) = cut_line(line.p0, line.p3, seen) {
                let before = (from - line.p0).hypot();
                contour.lines.push((along + before, from, to));
            }
            along += if shows {
                length(line)
            } else {
                let about = length(line);
                let straight = (line.p3 - line.p0).hypot();
                let accuracy = (about * 1e-6).max(1e-3);
                if about - straight < accuracy {
                    about
                } else {
                    line.arclen(accuracy)
                }
            };
        });
        contour.closed = closes;
    }
    let parts = &stroke.dash_pattern;
    let period: f64 = parts.iter().sum();
    let shown: f64 = (contours.iter().flat_map(|contour| &contour.lines))
        .map(|(_, from, to)| (*to - *from).hypot())
        .sum();
    let by = (shown / period * parts.len() as f64 / 2.0 / SHOWN_DASHES).max(1.0);
    let dashed = !parts.is_empty() && period > 0.0 && (period * by).is_finite();
    let mut path = BezPath::new();
    for Shown { lines, closed } in contours {
        let mut pattern = dashed.then(|| Pattern::new(parts, stroke.dash_offset, by));
        let mut done = 0.0;
        let mut at = None;
        let mut broken = 0;
        let start = lines.first().map(|line| line.1);
        for (along, from, to) in lines {
            if at != Some(from) {
                path.move_to(from);
                broken += 1;
            }
            at = Some(to);
            let Some(pattern) = &mut pattern else {
                path.line_to(to);
                continue;
            };
            pattern.go((along - done).max(0.0));
            pattern.dash(from, to, &mut path);
            done = along + (to - from).hypot();
        }
        if closed && !dashed && broken == 1 && at == start {
            path.close_path();
        }
    }
    path
}

/// The part of a line in a box.
fn cut_line(mut from: Point, mut to: Point, seen: Rect) -> Option<[Point; 2]> {
    for (axis, edge, sign) in [
        (0, seen.x0, 1.0),
        (0, seen.x1, -1.0),
        (1, seen.y0, 1.0),
        (1, seen.y1, -1.0),
    ] {
        let along = |p: Point| if axis == 0 { p.x } else { p.y };
        match [from, to].map(|point| (along(point) - edge) * sign >= 0.0) {
            [true, true] => {}
            [false, false] => return None,
            [false, true] => from = crossing(from, to, axis, edge),
            [true, false] => to = crossing(from, to, axis, edge),
        }
    }
    Some([from, to])
}

/// Where a line goes over an edge at a place on the axis.
fn crossing(from: Point, to: Point, axis: usize, edge: f64) -> Point {
    if axis == 0 {
        let share = (edge - from.x) / (to.x - from.x);
        Point::new(edge, from.y + (to.y - from.y) * share)
    } else {
        let share = (edge - from.y) / (to.y - from.y);
        Point::new(from.x + (to.x - from.x) * share, edge)
    }
}

#[cfg(test)]
mod tests {
    use vello::kurbo::{Cap, Circle, Join};

    use super::*;

    const SEEN: Rect = Rect::new(0.0, 0.0, 300.0, 200.0);

    fn covers(path: &BezPath, x: f64, y: f64) -> bool {
        path.winding(Point::new(x, y)) != 0
    }

    #[test]
    fn a_usual_shape_stays_as_it_is() {
        let circle = Circle::new((100.0, 100.0), 5000.0);
        assert!(within(&circle, None, Affine::IDENTITY, SEEN).is_none());
        let dashes = Stroke::new(3.0).with_dashes(2.0, [4.0, 2.0]);
        assert!(within(&circle, Some(&dashes), Affine::IDENTITY, SEEN).is_none());
    }

    #[test]
    fn a_huge_shape_covers_the_same_with_few_lines() {
        for radius in [1e6, 1e12, 1e30] {
            // Its right edge is at 150.
            let circle = Circle::new((150.0 - radius, 100.0), radius);
            let path = within(&circle, None, Affine::IDENTITY, SEEN).unwrap();
            assert!(path.elements().len() < 1000, "{}", path.elements().len());
            assert!(SEEN.inflate(2.0, 2.0).contains_rect(path.bounding_box()));
            if radius < 1e13 {
                assert!(covers(&path, 149.0, 100.0) && !covers(&path, 151.0, 100.0));
            }
            let ring = Stroke::new(20.0).with_join(Join::Round);
            let path = within(&circle, Some(&ring), Affine::IDENTITY, SEEN).unwrap();
            if radius < 1e13 {
                assert!(covers(&path, 141.0, 100.0) && covers(&path, 159.0, 100.0));
                assert!(!covers(&path, 139.0, 100.0) && !covers(&path, 161.0, 100.0));
            }
        }
    }

    #[test]
    fn a_hole_stays_a_hole() {
        let mut path = Rect::new(-1e9, -1e9, 1e9, 1e9).to_path(0.1);
        let hole = Rect::new(50.0, -1e9, 60.0, 1e9).to_path(0.1);
        path.extend(hole.reverse_subpaths());
        let path = within(&path, None, Affine::IDENTITY, SEEN).unwrap();
        assert!(covers(&path, 49.0, 100.0) && covers(&path, 61.0, 100.0));
        assert!(!covers(&path, 55.0, 100.0));
    }

    #[test]
    fn dashes_stay_in_place_when_those_beside_the_view_go() {
        let mut line = BezPath::new();
        line.move_to((-1e6, 50.0));
        line.line_to((1e6, 50.0));
        let stroke = Stroke::new(10.0)
            .with_caps(Cap::Butt)
            .with_dashes(3.0, [6.0, 4.0]);
        let path = within(&line, Some(&stroke), Affine::IDENTITY, SEEN).unwrap();
        assert!(path.elements().len() < 400);
        for x in 1..299 {
            // The pattern starts 3 pixels before the line.
            let place = (f64::from(x) + 0.5 + 3.0).rem_euclid(10.0);
            assert_eq!(covers(&path, f64::from(x) + 0.5, 50.0), place < 6.0, "{x}");
        }
    }

    #[test]
    fn dashes_thinner_than_a_pixel_cover_as_much() {
        let mut line = BezPath::new();
        line.move_to((0.0, 50.0));
        line.line_to((1e9, 50.0));
        let stroke = Stroke::new(10.0)
            .with_caps(Cap::Butt)
            .with_dashes(0.0, [1e-6, 3e-6]);
        let path = within(&line, Some(&stroke), Affine::IDENTITY, SEEN).unwrap();
        assert!(path.elements().len() < 700_000);
        let area = path.area().abs() / (10.0 * 302.0);
        assert!((area - 0.25).abs() < 0.01, "{area}");
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, below: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 33) as usize % below
        }

        fn of(&mut self, from: f64, to: f64) -> f64 {
            from + (to - from) * self.below(1 << 20) as f64 / f64::from(1 << 20)
        }

        fn point(&mut self) -> Point {
            Point::new(self.of(-300.0, 600.0), self.of(-300.0, 500.0))
        }

        fn path(&mut self) -> BezPath {
            let mut path = BezPath::new();
            for _ in 0..1 + self.below(3) {
                path.move_to(self.point());
                for _ in 0..1 + self.below(5) {
                    match self.below(3) {
                        0 => path.line_to(self.point()),
                        1 => path.quad_to(self.point(), self.point()),
                        _ => path.curve_to(self.point(), self.point(), self.point()),
                    }
                }
                if self.below(2) == 0 {
                    path.close_path();
                }
            }
            path
        }

        fn stroke(&mut self) -> Stroke {
            let caps = [Cap::Butt, Cap::Round, Cap::Square];
            let joins = [Join::Miter, Join::Round, Join::Bevel];
            let stroke = Stroke::new(self.of(1.0, 12.0))
                .with_caps(caps[self.below(3)])
                .with_join(joins[self.below(3)]);
            if self.below(2) == 0 {
                return stroke;
            }
            let dashes: Vec<_> = (0..2 + 2 * self.below(2))
                .map(|_| self.of(2.0, 90.0))
                .collect();
            stroke.with_dashes(self.of(-200.0, 200.0), dashes)
        }
    }

    /// Whether a point is as far from the edge as the two can differ.
    fn is_clear(path: &BezPath, at: Point) -> bool {
        path.segments().all(|segment| {
            vello::kurbo::ParamCurveNearest::nearest(&segment, at, 0.01).distance_sq > 0.5
        })
    }

    /// `VELLIUM_SHAPE_SEEDS=0..5000` runs other seeds than the usual few.
    #[test]
    fn what_shows_of_random_shapes_is_the_same_as_of_all_of_them() {
        let seeds = std::env::var("VELLIUM_SHAPE_SEEDS").unwrap_or("0..60".into());
        let (from, to) = seeds.split_once("..").expect("a range of seeds");
        for seed in from.parse().unwrap()..to.parse::<u64>().unwrap() {
            let mut random = Random((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let path = random.path();
            let stroke = (random.below(3) > 0).then(|| random.stroke());
            let scale = random.of(0.5, 2.0);
            let matrix = Affine::translate((random.of(-90.0, 90.0), 5.0))
                * Affine::rotate(random.of(0.0, 6.0))
                * Affine::scale(scale);
            let Some(cut) = cut_shape(&path, stroke.as_ref(), matrix, SEEN, 0.0, 0.0) else {
                continue;
            };
            let whole = match &stroke {
                // A fill closes what is open.
                None => {
                    let mut closed = BezPath::new();
                    for element in &path {
                        if matches!(element, PathEl::MoveTo(_)) && !closed.is_empty() {
                            closed.close_path();
                        }
                        closed.push(element);
                    }
                    closed.close_path();
                    closed
                }
                Some(stroke) => kurbo::stroke(&path, stroke, &Default::default(), 0.01),
            };
            let whole = matrix * whole;
            let mut apart = 0;
            for _ in 0..60 {
                let at = Point::new(random.of(0.0, 300.0), random.of(0.0, 200.0));
                let own = whole.winding(at) != 0;
                if own != covers(&cut, at.x, at.y) && is_clear(&whole, at) {
                    apart += 1;
                }
            }
            // Where a line turns in less than its width the two can differ.
            assert!(apart <= 1, "seed {seed}: {stroke:?} {}", path.to_svg());
        }
    }

    #[test]
    fn what_has_no_size_draws_nothing() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((f64::INFINITY, 9.0));
        path.line_to((f64::NAN, 9.0));
        let empty = within(&path, None, Affine::IDENTITY, SEEN).unwrap();
        assert!(empty.elements().is_empty());
        let turned = Affine::scale(f64::INFINITY);
        assert!(
            within(&SEEN, None, turned, SEEN)
                .unwrap()
                .elements()
                .is_empty()
        );
    }
}
