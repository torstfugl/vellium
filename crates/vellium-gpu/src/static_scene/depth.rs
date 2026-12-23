// SPDX-License-Identifier: MIT

use std::collections::{HashMap, HashSet};

use vellium_paint::{DisplayItem, InversePlane, Matrix, PropertyTrees, TransformId};
use vellium_types::{Rect, fragment::FragmentId};

#[derive(Clone, Copy)]
struct Plane {
    context: TransformId,
    transform: TransformId,
    /// A node in the plane that the whole context lies flat in.
    around: Option<TransformId>,
}

/// The plane of a transform node and those around it, from the inside out.
fn planes_of(planes: &[Option<Plane>], transform: TransformId) -> impl Iterator<Item = Plane> {
    let plane = |id: TransformId| planes[id.0 as usize];
    std::iter::successors(plane(transform), move |inner| plane(inner.around?))
}

pub(super) fn paint_order(
    items: &[DisplayItem],
    properties: &PropertyTrees,
    matrices: &[Matrix],
    warned: &mut HashSet<FragmentId>,
) -> Vec<usize> {
    let mut planes: Vec<Option<Plane>> = vec![None; matrices.len()];
    for (i, node) in properties.transforms.iter().enumerate().skip(1) {
        let parent = node.parent.0 as usize;
        let transform = TransformId(i as u32);
        planes[i] = match planes[parent] {
            Some(plane) if properties.transforms[parent].preserve_3d && !node.flattens => {
                Some(Plane { transform, ..plane })
            }
            around if node.preserve_3d => Some(Plane {
                context: transform,
                transform,
                around: around.map(|_| node.parent),
            }),
            around => around,
        };
    }
    let mut order: Vec<_> = (0..items.len()).collect();
    if !planes.iter().any(Option::is_some) {
        return order;
    }
    let crossing = intersections(items, matrices, &planes);
    for &context in &crossing {
        let node = &properties.transforms[context.0 as usize];
        if let Some(fragment) = node.fragment
            && warned.insert(fragment)
        {
            eprintln!(
                "vellium-gpu: intersecting preserve-3d planes in stacking context {} (node {}), using CSS paint order",
                fragment.0,
                node.owner.raw(),
            );
        }
    }

    // A context sorts before the one around it, which then moves it as a part
    // of one plane.
    let level = |plane: Plane| planes_of(&planes, plane.transform).count();
    let deepest = planes.iter().flatten().map(|&plane| level(plane)).max();
    for level in (1..=deepest.unwrap_or(0)).rev() {
        sort_level(items, matrices, &planes, &crossing, level, &mut order);
    }
    order
}

/// Sorts the contexts with `level` planes from the outermost to their own.
fn sort_level(
    items: &[DisplayItem],
    matrices: &[Matrix],
    planes: &[Option<Plane>],
    crossing: &HashSet<TransformId>,
    level: usize,
    order: &mut [usize],
) {
    let plane_of = |index: usize| {
        let transform = items[index].properties.transform;
        let outside = planes_of(planes, transform).count().checked_sub(level)?;
        planes_of(planes, transform).nth(outside)
    };
    let mut depth = vec![None; matrices.len()];
    let mut start = 0;
    while start < order.len() {
        let Some(plane) = plane_of(order[start]) else {
            start += 1;
            continue;
        };
        let effect = items[order[start]].properties.effect;
        let mut end = start + 1;
        while end < order.len()
            && items[order[end]].properties.effect == effect
            && plane_of(order[end]).is_some_and(|other| other.context == plane.context)
        {
            end += 1;
        }
        if !crossing.contains(&plane.context) {
            let mut seen: Vec<([f64; 3], f32)> = Vec::new();
            for &index in &order[start..end] {
                let transform = plane_of(index).unwrap().transform.0 as usize;
                if depth[transform].is_some() {
                    continue;
                }
                let own = plane_depth(matrices[transform]);
                // Boxes in one plane keep their order, wherever they are on it.
                let corners = project(
                    items[index].bounds,
                    matrices[items[index].properties.transform.0 as usize],
                );
                let same = own.and_then(|own| {
                    seen.iter().find(|(other, _)| {
                        let [a, b, c] = std::array::from_fn(|i| own[i] - other[i]);
                        corners
                            .iter()
                            .all(|[x, y]| (a * x + b * y + c).abs() < COPLANAR)
                    })
                });
                let z =
                    same.map_or_else(|| depth_in(&items[index], matrices, transform), |&(_, z)| z);
                depth[transform] = Some(z);
                seen.extend(own.map(|own| (own, z)));
            }
            let z = |index: usize| depth[plane_of(index).unwrap().transform.0 as usize].unwrap();
            order[start..end].sort_by(|&a, &b| z(a).total_cmp(&z(b)));
        }
        start = end;
    }
}

/// Planes closer than this many pixels count as one.
const COPLANAR: f64 = 1e-2;

/// How near the center of an item is, on the plane of a transform node.
fn depth_in(item: &DisplayItem, matrices: &[Matrix], plane: usize) -> f32 {
    let x = item.bounds.origin.x + item.bounds.size.width * 0.5;
    let y = item.bounds.origin.y + item.bounds.size.height * 0.5;
    let m = matrices[plane];
    let own = item.properties.transform.0 as usize;
    if own != plane
        && let Some([a, b, c]) = plane_depth(m)
    {
        // Another transform took the item to its place on the plane.
        let at = matrices[own];
        let [x, y, w] = [0, 1, 3].map(|i| f64::from(at[0][i] * x + at[1][i] * y + at[3][i]));
        return ((a * x + b * y) / w.max(1e-6) + c) as f32;
    }
    let z = m[0][2] * x + m[1][2] * y + m[3][2];
    let w = m[0][3] * x + m[1][3] * y + m[3][3];
    z / w.max(1e-6)
}

/// Z/W of a plane, which is affine in projected X/W and Y/W. `None` if the
/// plane is seen from its edge.
fn plane_depth(world: Matrix) -> Option<[f64; 3]> {
    let InversePlane(inverse) = InversePlane::new(world)?;
    let z = [world[0][2], world[1][2], world[3][2]].map(f64::from);
    Some(std::array::from_fn(|column| {
        (0..3).map(|i| z[i] * inverse[i][column]).sum()
    }))
}

type Point = [f64; 2];

struct Surface {
    transform: TransformId,
    polygon: Vec<Point>,
    /// See [`plane_depth`].
    depth: [f64; 3],
}

fn intersections(
    items: &[DisplayItem],
    matrices: &[Matrix],
    planes: &[Option<Plane>],
) -> HashSet<TransformId> {
    let mut groups: HashMap<_, Vec<Surface>> = HashMap::new();
    let mut crossing = HashSet::new();
    for item in items {
        let transform = item.properties.transform;
        for plane in planes_of(planes, transform) {
            if crossing.contains(&plane.context) {
                continue;
            }
            let Some(depth) = plane_depth(matrices[plane.transform.0 as usize]) else {
                continue;
            };
            let polygon = project(item.bounds, matrices[transform.0 as usize]);
            if polygon.len() < 3 || area(&polygon).abs() < 1e-6 {
                continue;
            }
            let surface = Surface {
                transform: plane.transform,
                polygon,
                depth,
            };
            let siblings = groups.entry(plane.context).or_default();
            if siblings
                .iter()
                .any(|other| other.transform != surface.transform && intersects(other, &surface))
            {
                crossing.insert(plane.context);
                siblings.clear();
            } else {
                siblings.push(surface);
            }
        }
    }
    crossing
}

fn project(rect: Rect, matrix: Matrix) -> Vec<Point> {
    let m = matrix.map(|column| column.map(f64::from));
    let [x, y, right, bottom] =
        [rect.origin.x, rect.origin.y, rect.max_x(), rect.max_y()].map(f64::from);
    let corners = [[x, y], [right, y], [right, bottom], [x, bottom]]
        .map(|[x, y]| [0, 1, 3].map(|row| m[0][row] * x + m[1][row] * y + m[3][row]));
    clip(&corners, |p| p[2] - 1e-6)
        .into_iter()
        .map(|[x, y, w]| [x / w, y / w])
        .collect()
}

fn intersects(a: &Surface, b: &Surface) -> bool {
    let mut overlap = a.polygon.clone();
    let orientation = area(&b.polygon).signum();
    for (start, end) in edges(&b.polygon) {
        overlap = clip(&overlap, |point| {
            orientation * cross(delta(end, start), delta(point, start))
        });
        if overlap.len() < 3 {
            return false;
        }
    }
    if area(&overlap).abs() < 1e-6 {
        return false;
    }
    let [x, y, b] = std::array::from_fn(|i| a.depth[i] - b.depth[i]);
    let mut above = false;
    let mut below = false;
    for [px, py] in overlap {
        let delta = x * px + y * py + b;
        above |= delta > 1e-4;
        below |= delta < -1e-4;
    }
    above && below
}

fn edges(polygon: &[Point]) -> impl Iterator<Item = (Point, Point)> {
    polygon
        .iter()
        .copied()
        .zip(polygon.iter().copied().cycle().skip(1))
}

fn area(polygon: &[Point]) -> f64 {
    edges(polygon).map(|(p, q)| cross(p, q)).sum::<f64>() * 0.5
}

fn delta(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn clip<const N: usize>(polygon: &[[f64; N]], distance: impl Fn([f64; N]) -> f64) -> Vec<[f64; N]> {
    let Some(&last) = polygon.last() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut previous = last;
    let mut previous_distance = distance(previous);
    for &point in polygon {
        let next_distance = distance(point);
        if (previous_distance < 0.0) != (next_distance < 0.0) {
            let t = previous_distance / (previous_distance - next_distance);
            out.push(std::array::from_fn(|i| {
                previous[i] + (point[i] - previous[i]) * t
            }));
        }
        if next_distance >= 0.0 {
            out.push(point);
        }
        previous = point;
        previous_distance = next_distance;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: Matrix = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];

    #[test]
    fn only_depth_crossings_inside_the_projected_overlap_trigger_fallback() {
        let a = Surface {
            transform: TransformId(1),
            polygon: project(Rect::new(0.0, 0.0, 10.0, 10.0), IDENTITY),
            depth: [0.0; 3],
        };
        let mut b = Surface {
            transform: TransformId(2),
            polygon: project(Rect::new(3.0, 0.0, 8.0, 10.0), IDENTITY),
            depth: [1.0, 0.0, -6.0],
        };
        assert!(intersects(&a, &b));
        b.depth[2] = -1.0;
        assert!(!intersects(&a, &b));
        b.depth = [0.0; 3];
        assert!(!intersects(&a, &b));
        b.depth = [1.0, 0.0, -6.0];
        b.polygon = project(Rect::new(3.0, 11.0, 8.0, 10.0), IDENTITY);
        assert!(!intersects(&a, &b));
    }
}
