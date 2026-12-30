// SPDX-License-Identifier: MIT
//! Which pixels each effect group has to draw so that some of the window comes
//! out right.

use vellium_paint::{
    ClipId, CommittedFrame, Compose, EffectId, EffectNode, Filter, Matrix, backdrop_bounds,
    effect_order, outsets,
};

use super::{
    instances::{clip_box, clip_stop},
    tiles::{PixelRect, intersection, pixel_bounds, separate},
    whole_window,
};

/// Lists of areas that share no pixel, by effect. The first is the scene.
pub(super) struct Regions {
    /// What the group draws of itself. A backdrop filter in it can need more
    /// than the group shows.
    pub inside: Vec<Vec<PixelRect>>,
    /// What has to be right in the group around it once it is drawn there.
    pub outside: Vec<Vec<PixelRect>>,
    /// The bounds of its clips up to those of the group around it. Nothing of
    /// the group shows outside of them.
    pub clips: Vec<Option<PixelRect>>,
    /// Where its backdrop filter shows, inside its clips.
    pub backdrops: Vec<Option<PixelRect>>,
    /// The group in it that is its mask.
    pub masks: Vec<Option<EffectId>>,
    /// How far its own filters spread its pixels.
    pub spread: Vec<[u32; 4]>,
    /// The last group right in the scene whose backdrop filter shows in most of
    /// the window, such as a dialog over a blurred page.
    pub cover: Option<EffectId>,
}

impl Regions {
    /// `areas` share no pixel. More than those are drawn when a backdrop filter
    /// needs what is around them. Nothing is needed of what is drawn before the
    /// group `from` and its backdrop filter.
    pub fn new(
        frame: &CommittedFrame,
        matrices: &[Matrix],
        areas: Vec<PixelRect>,
        from: Option<EffectId>,
    ) -> Self {
        let trees = &frame.frame.property_trees;
        let effects = &trees.effects;
        let window = whole_window(frame);
        let scale = frame.viewport.scale as f32;
        let mut regions = Self {
            inside: vec![Vec::new(); effects.len()],
            outside: vec![Vec::new(); effects.len()],
            clips: vec![Some(window); effects.len()],
            backdrops: vec![None; effects.len()],
            masks: vec![None; effects.len()],
            spread: vec![[0; 4]; effects.len()],
            cover: None,
        };
        regions.inside[0] = areas;
        if effects.len() == 1 {
            return regions;
        }
        for (index, effect) in effects.iter().enumerate().skip(1) {
            let around = effects[effect.parent.0 as usize].clip;
            let stop = clip_stop(&trees.clips, effect.clip, around);
            let mut clip = effect.clip;
            let bounds = &mut regions.clips[index];
            while clip != stop && clip != ClipId(0) {
                let node = &trees.clips[clip.0 as usize];
                let world = matrices[node.space.0 as usize];
                *bounds = bounds.and_then(|bounds| clip_box(bounds, node, world, scale));
                clip = node.parent;
            }
            if !effect.backdrop.is_empty() {
                let id = EffectId(index as u32);
                let shown = backdrop_bounds(trees, matrices, id, frame.viewport)
                    .map_or(Some(window), |rect| {
                        pixel_bounds(rect, frame.viewport, false)
                    });
                regions.backdrops[index] = shown.zip(*bounds).and_then(|(a, b)| intersection(a, b));
            }
            regions.spread[index] = outsets(&effect.filters, scale);
            if effect.compose == Compose::Masks {
                regions.masks[effect.parent.0 as usize] = Some(EffectId(index as u32));
            }
        }
        let Some(order) = effect_order(&frame.frame) else {
            // A group in pieces is drawn anew for each.
            let areas = if effects.iter().all(EffectNode::is_plain) {
                regions.inside[0].clone()
            } else {
                vec![window]
            };
            regions.inside.fill(areas.clone());
            regions.outside.fill(areas);
            return regions;
        };
        let mut children = vec![Vec::new(); effects.len()];
        for (id, _) in order {
            children[effects[id.0 as usize].parent.0 as usize].push(id.0 as usize);
        }
        let size = |[_, _, width, height]: PixelRect| u64::from(width) * u64::from(height);
        let covers = |&&child: &&usize| {
            // A mask can change without anything that is below it.
            regions.masks[child].is_none()
                && regions.backdrops[child].is_some_and(|area| size(area) > size(window) / 2)
        };
        let cover = children[0].iter().rev().find(covers);
        regions.cover = cover.map(|&child| EffectId(child as u32));
        // Parents come before their children in the tree.
        for (group, children) in children.iter().enumerate() {
            let mut needed = std::mem::take(&mut regions.inside[group]);
            for &child in children.iter().rev() {
                let effect = &effects[child];
                let shown: Vec<_> = regions.clips[child]
                    .iter()
                    .flat_map(|&clip| parts(&needed, clip))
                    .collect();
                regions.inside[child] = sources(&shown, regions.spread[child], window);
                regions.outside[child].clone_from(&needed);
                if from == Some(EffectId(child as u32)) {
                    break;
                }
                if let Some(backdrop) = regions.backdrops[child] {
                    let shown: Vec<_> = parts(&needed, backdrop).collect();
                    if !shown.is_empty() {
                        needed.extend(backdrop_sources(&shown, &effect.backdrop, scale, window));
                        needed = separate(needed);
                    }
                }
            }
            regions.inside[group] = needed;
        }
        regions
    }
}

/// What a backdrop filter reads of the group around it.
pub(super) fn backdrop_sources(
    shown: &[PixelRect],
    filters: &[Filter],
    scale: f32,
    window: PixelRect,
) -> Vec<PixelRect> {
    sources(shown, outsets(filters, scale), window)
}

/// The pixels whose color can get into `shown` through a filter that spreads
/// them by `outsets`.
fn sources(shown: &[PixelRect], outsets: [u32; 4], window: PixelRect) -> Vec<PixelRect> {
    let [left, top, right, bottom] = outsets;
    let from = |&area| grown(area, [right, bottom, left, top], window);
    separate(shown.iter().map(from).collect())
}

/// An area with more on the left, top, right and bottom, as far as the window.
pub(super) fn grown(
    [x, y, width, height]: PixelRect,
    [left, top, right, bottom]: [u32; 4],
    window: PixelRect,
) -> PixelRect {
    let [from_x, from_y] = [x.saturating_sub(left), y.saturating_sub(top)];
    let to_x = (x + width).saturating_add(right).min(window[2]);
    let to_y = (y + height).saturating_add(bottom).min(window[3]);
    [from_x, from_y, to_x - from_x, to_y - from_y]
}

/// The parts of an area that are in others.
pub(super) fn parts(others: &[PixelRect], area: PixelRect) -> impl Iterator<Item = PixelRect> {
    others
        .iter()
        .filter_map(move |&other| intersection(area, other))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shadow_takes_its_pixels_from_the_other_side() {
        let window = [0, 0, 100, 100];
        assert_eq!(
            sources(&[[50, 50, 10, 10]], [2, 0, 12, 7], window),
            [[38, 43, 24, 17]]
        );
        assert_eq!(sources(&[[0, 95, 10, 5]], [4; 4], window), [[0, 91, 14, 9]]);
    }

    #[test]
    fn areas_that_share_pixels_become_one() {
        let areas = vec![
            [0, 0, 10, 10],
            [40, 0, 10, 10],
            [10, 0, 5, 5],
            [5, 5, 38, 2],
        ];
        assert_eq!(separate(areas), [[0, 0, 50, 10]]);
    }

    #[test]
    fn what_a_blurred_header_needs_leaves_out_the_page_beside_a_sidebar() {
        let shown = [[0, 0, 1000, 50], [0, 50, 200, 650]];
        let needed = sources(&shown, [24; 4], [0, 0, 1000, 700]);
        let drawn: u32 = needed.iter().map(|[_, _, w, h]| w * h).sum();
        assert_eq!(drawn, 1000 * 74 + 224 * 626);
    }
}
