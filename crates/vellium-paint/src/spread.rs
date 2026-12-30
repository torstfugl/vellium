// SPDX-License-Identifier: MIT
//! How far a change goes through the effects it is drawn in and those drawn
//! over it.

use vellium_types::{Rect, render::Viewport};

use crate::{EffectId, Filter, Frame, Matrix, PropertyTrees, project_bounds};

/// The kernel of a blur in device pixels: the distance between its samples, and
/// how many there are on each side.
pub fn blur_kernel(sigma: f32) -> [f32; 2] {
    let radius = (sigma.max(0.0) * 3.0).ceil();
    let step = (radius / 64.0).ceil().max(1.0);
    [step, (radius / step).ceil()]
}

/// How many device pixels a pixel's color travels at most on its way through
/// filters, to the left, top, right and bottom.
pub fn outsets(filters: &[Filter], scale: f32) -> [u32; 4] {
    // Far past any window, and far from an overflow.
    let limit = |reach: f32| reach.clamp(0.0, 1e6) as u32;
    let mut all = [0; 4];
    for filter in filters {
        let [step, taps] = blur_kernel(filter.sigma() * scale);
        let blur = step * taps;
        let sides = match filter {
            Filter::Blur(_) => [blur; 4],
            Filter::DropShadow(shadow) | Filter::TextShadow(shadow) => {
                let [x, y] = [shadow.offset.x * scale, shadow.offset.y * scale];
                // The blur comes first, and goes as far on every side.
                [-x.floor(), -y.floor(), x.ceil(), y.ceil()].map(|side| blur + side.max(0.0))
            }
            _ => continue,
        };
        for (all, side) in all.iter_mut().zip(sides) {
            *all = (*all + limit(side)).min(1_000_000);
        }
    }
    all
}

impl Filter {
    /// The deviation of the blur in the filter, in CSS pixels. CSS gives the
    /// blur of a text shadow as twice that.
    pub fn sigma(&self) -> f32 {
        match self {
            Self::Blur(sigma) => *sigma,
            Self::DropShadow(shadow) => shadow.blur,
            Self::TextShadow(shadow) => shadow.blur * 0.5,
            _ => 0.0,
        }
    }
}

/// The effect groups in the order they are drawn in, each with its first item.
/// `None` if the items of one are not in one piece.
pub fn effect_order(frame: &Frame) -> Option<Vec<(EffectId, usize)>> {
    let effects = &frame.property_trees.effects;
    let mut order = Vec::new();
    let mut drawn = vec![false; effects.len()];
    let mut open = EffectId(0);
    for (index, item) in frame.display_list.iter().enumerate() {
        let effect = item.properties.effect;
        if effect == open {
            continue;
        }
        let around = |effect| {
            std::iter::successors(Some(effect), |id: &EffectId| {
                (*id != EffectId(0)).then(|| effects[id.0 as usize].parent)
            })
        };
        let start = order.len();
        for id in around(effect).take_while(|&id| id != EffectId(0)) {
            if !std::mem::replace(&mut drawn[id.0 as usize], true) {
                order.push((id, index));
            } else if around(open).any(|other| other == id) {
                break;
            } else {
                return None;
            }
        }
        order[start..].reverse();
        open = effect;
    }
    Some(order)
}

/// A part of the window that draws differently, in CSS pixels.
pub(crate) struct Change {
    /// The place in the new list, from 1 on. Something that left the list has
    /// the place of the item before it.
    pub at: usize,
    pub effect: EffectId,
    pub area: Rect,
}

/// What a frame draws, with the transforms of its nodes.
pub(crate) type Drawn<'a> = (&'a Frame, &'a [Matrix]);

/// A backdrop filter that meets more separate changes than this counts them as
/// one.
const MAX_HITS: usize = 8;

/// All that differs in the window after `changes`. `None` if that is unknown.
/// The frames have the same number of effects.
pub(crate) fn spread(
    old: Drawn<'_>,
    next: Drawn<'_>,
    viewport: Viewport,
    mut changes: Vec<Change>,
) -> Option<Vec<Rect>> {
    let trees = [&old.0.property_trees, &next.0.property_trees];
    let effects = trees.map(|trees| &*trees.effects);
    if effects.iter().all(|all| all.iter().all(|e| e.is_plain())) {
        return Some(changes.into_iter().map(|change| change.area).collect());
    }
    if effects[0]
        .iter()
        .zip(effects[1])
        .any(|(a, b)| a.parent != b.parent)
    {
        return None;
    }
    let scale = viewport.scale as f32;
    let window = Rect::new(0.0, 0.0, viewport.css.width, viewport.css.height);
    // An effect that changed itself spreads the old pixels as it did and the
    // new ones as it does.
    let reach = |filters: fn(&crate::EffectNode) -> &[Filter], id: EffectId| {
        let [a, b] = effects.map(|all| outsets(filters(&all[id.0 as usize]), scale));
        std::array::from_fn(|side| a[side].max(b[side]) as f32 / scale)
    };
    let grown = |area: Rect, [left, top, right, bottom]: [f32; 4]| {
        Rect::new(
            area.origin.x - left,
            area.origin.y - top,
            area.size.width + left + right,
            area.size.height + top + bottom,
        )
    };
    let mut groups: Vec<Vec<Rect>> = vec![Vec::new(); effects[1].len()];
    let add = |groups: &mut [Vec<Rect>], mut area: Rect, mut effect: EffectId| {
        while effect != EffectId(0) {
            groups[effect.0 as usize].push(area);
            let sides = reach(|node| &node.filters, effect);
            let Some(seen) = grown(area, sides).intersection(&window) else {
                return;
            };
            area = seen;
            effect = effects[1][effect.0 as usize].parent;
        }
        groups[0].push(area);
    };
    changes.sort_by_key(|change| change.at);
    let mut changes = changes.into_iter().peekable();
    for (id, first) in effect_order(next.0)? {
        let node = &effects[1][id.0 as usize];
        if node.backdrop.is_empty() {
            continue;
        }
        while let Some(change) = changes.next_if(|change| change.at <= first) {
            add(&mut groups, change.area, change.effect);
        }
        let sides = reach(|node| &node.backdrop, id);
        let shown = [old, next].map(|(frame, matrices)| {
            backdrop_bounds(&frame.property_trees, matrices, id, viewport).unwrap_or(window)
        });
        let below = groups[node.parent.0 as usize].iter();
        let mut hits: Vec<_> = below
            .flat_map(|&area| shown.map(|shown| grown(area, sides).intersection(&shown)))
            .flatten()
            .collect();
        hits.dedup();
        if hits.len() > MAX_HITS {
            hits = hits.into_iter().reduce(union).into_iter().collect();
        }
        for area in hits {
            add(&mut groups, area, node.parent);
        }
    }
    for change in changes {
        add(&mut groups, change.area, change.effect);
    }
    Some(std::mem::take(&mut groups[0]))
}

/// Where a backdrop filter can show, in CSS pixels. `None` if it crosses the
/// plane of the eye.
pub fn backdrop_bounds(
    trees: &PropertyTrees,
    matrices: &[Matrix],
    id: EffectId,
    viewport: Viewport,
) -> Option<Rect> {
    let node = &trees.effects[id.0 as usize];
    // The soft edge, and the snap to whole pixels.
    let fringe = 2.0 / viewport.scale as f32;
    let bounds = project_bounds(node.bounds.rect, matrices[node.space.0 as usize])?;
    Some(Rect::new(
        bounds.origin.x - fringe,
        bounds.origin.y - fringe,
        bounds.size.width + 2.0 * fringe,
        bounds.size.height + 2.0 * fringe,
    ))
}

pub(crate) fn union(a: Rect, b: Rect) -> Rect {
    let [x, y] = [a.origin.x.min(b.origin.x), a.origin.y.min(b.origin.y)];
    let [right, bottom] = [a.max_x().max(b.max_x()), a.max_y().max(b.max_y())];
    Rect::new(x, y, right - x, bottom - y)
}
