// SPDX-License-Identifier: MIT
//! The walk that built the last frame. An edit inside a paragraph changes what
//! a few fragments draw, and the next frame takes everything else from here.

use std::{collections::BTreeMap, sync::Arc};

use rustc_hash::FxHashSet;
use vellium_types::{DocumentId, DocumentNode, Point, render::ResourceSeq};

use crate::{
    DisplayItem, Frame, HitRegion, ImageSource, Primitive, ScrollId,
    frame::{Source, emit, hit_target},
    input::*,
    properties::{PropertyBuilder, ScrollAhead, TransformId, culled, own_transform},
    stacking::{PaintFragment, Phase},
};

/// The visible fragments of a document in paint order, and what they put out.
#[derive(Debug, Default)]
pub(crate) struct Walk {
    pub document: DocumentId,
    pub fragments: Vec<PaintFragment>,
    /// Fragments left out with everything below them.
    pub skipped: Vec<Skipped>,
    /// See [`PropertyBuilder::hidden_effects`].
    pub hidden: Vec<bool>,
    pub steps: Vec<Step>,
    /// Where the compositor had scrolled ahead.
    pub ahead: BTreeMap<DocumentNode, ScrollAhead>,
}

/// A fragment left out of the walk.
#[derive(Debug)]
pub(crate) struct Skipped {
    pub id: FragmentId,
    /// See [`PaintFragment::origin`].
    pub origin: Point,
    /// The space around it.
    pub space: TransformId,
    /// What [`culled`] it, or `None` if it has no box.
    pub by: Option<ScrollId>,
}

/// One phase of one fragment, with where its items and hit regions start.
#[derive(Debug)]
pub(crate) struct Step {
    pub index: u32,
    pub phase: Phase,
    pub items: u32,
    pub regions: u32,
}

impl Walk {
    /// The next frame, if all that differs from `last` is what the fragments
    /// among `changed`, or any without it, draw, the transforms they have, how
    /// much there is to scroll in them and how far they stick. `same_paths` says that no node has
    /// other event parents or listeners than before. `None` leaves the walk
    /// unusable.
    pub fn repaint(
        &mut self,
        last: &Frame,
        changed: Option<&FxHashSet<FragmentId>>,
        tree: &mut impl Source,
        (mirror, same_paths): (&dyn MirrorRead, bool),
        resource_updates: ResourceSeq,
    ) -> Option<(Frame, crate::PaintCounts)> {
        let may_differ = |id: &FragmentId| changed.is_none_or(|changed| changed.contains(id));
        // A change elsewhere is below a skipped fragment, or its parent
        // changed too.
        let mut again = Vec::new();
        let mut grown = Vec::new();
        let mut rescrolled = false;
        let trees = &last.property_trees;
        let mut transforms = None;
        let mut scrolls = trees.scrolls.clone();
        for (index, paint) in self.fragments.iter_mut().enumerate() {
            if !may_differ(&paint.id) {
                continue;
            }
            let fragment = tree.fragment(paint.id, paint.origin)?;
            if Arc::ptr_eq(&fragment, &paint.fragment) {
                continue;
            }
            if !redraws_alone(paint, &fragment) {
                return None;
            }
            if fragment.style.transform != paint.fragment.style.transform
                || fragment.style.transform_origin != paint.fragment.style.transform_origin
            {
                let transforms = transforms.get_or_insert_with(|| trees.transforms.to_vec());
                let node = &mut transforms[paint.decoration.transform.0 as usize];
                node.local = own_transform(&fragment);
            }
            if let (Some(old), Some(new)) = (paint.fragment.sticky, fragment.sticky)
                && old != new
            {
                let transforms = transforms.get_or_insert_with(|| trees.transforms.to_vec());
                let node = &mut transforms[paint.decoration.transform.0 as usize];
                if let Some(node) = &mut node.sticky {
                    node.containing_rect = new.containing_rect;
                }
            }
            if let (Some(old), Some(new)) = (&paint.fragment.scroll, &fragment.scroll)
                && old.content != new.content
                && (new.scroll_x || new.scroll_y)
            {
                scrolls[paint.content.scroll.0 as usize].overflow = new.content;
                rescrolled = true;
            }
            if fragment.ink_overflow != paint.fragment.ink_overflow {
                grown.push(index);
            }
            // A new transform, more to scroll or more room to stick changes no item.
            let draws = |f: &Fragment| !matches!(f.content, FragmentContent::None);
            if fragment.border_box != paint.fragment.border_box
                || draws(&fragment)
                || draws(&paint.fragment)
            {
                again.push(index as u32);
            }
            paint.fragment = fragment;
        }
        let screen = self.fragments.first()?.fragment.border_box;
        let moved = transforms.is_some() || rescrolled;
        let transforms = transforms.map_or_else(|| trees.transforms.clone(), Arc::from);
        if moved {
            // That can bring anything in or out of reach.
            grown = (0..self.fragments.len()).collect();
            for scroll in &mut scrolls {
                scroll.covers = None;
            }
        }
        for index in grown {
            let paint = &self.fragments[index];
            let ink = paint.fragment.ink_overflow;
            let nodes = (&*transforms, &*scrolls, &*trees.animations);
            if ink.is_some_and(|ink| {
                culled(
                    nodes,
                    (paint.space, TransformId(0)),
                    ink,
                    screen,
                    &self.ahead,
                )
                .is_some()
            }) {
                return None;
            }
        }
        for skipped in &self.skipped {
            let changed = may_differ(&skipped.id);
            if !changed && !moved {
                continue;
            }
            let fragment = tree.fragment(skipped.id, skipped.origin)?;
            let boxless = fragment.style.display == Display::None;
            let space = (skipped.space, TransformId(0));
            let nodes = (&*transforms, &*scrolls, &*trees.animations);
            let by = fragment
                .ink_overflow
                .filter(|_| !boxless)
                .and_then(|ink| culled(nodes, space, ink, screen, &self.ahead))
                .map(|(scroll, covers)| {
                    if scroll != ScrollId(0) {
                        scrolls[scroll.0 as usize].covers = Some(covers);
                    }
                    scroll
                });
            if by != skipped.by || boxless != skipped.by.is_none() {
                return None;
            }
        }
        let mut frame = last.clone();
        frame.property_trees.transforms = transforms;
        frame.property_trees.scrolls = scrolls;
        frame.resource_updates = resource_updates;
        frame.damage = crate::Damage::Full;
        let versioned = |item: &DisplayItem| {
            matches!(&item.primitive, Primitive::Image(image)
                if matches!(image.source, ImageSource::Canvas { .. }))
        };
        if again.is_empty()
            && same_paths
            && (last.resource_updates == resource_updates
                || !last.display_list.iter().any(versioned))
        {
            return Some((frame, crate::PaintCounts::default()));
        }
        let mut properties = PropertyBuilder::new();
        properties.document = self.document;
        let (old_items, old_regions) = (&last.display_list, &last.hit_test.regions);
        let mut items = Vec::with_capacity(old_items.len() + again.len());
        let mut regions = Vec::with_capacity(old_regions.len() + again.len());
        let mut counts = crate::PaintCounts::default();
        let mut steps = self.steps.iter_mut().peekable();
        while let Some(step) = steps.next() {
            let (item, region) = (step.items as usize, step.regions as usize);
            let (item_end, region_end) = steps
                .peek()
                .map_or((old_items.len(), old_regions.len()), |next| {
                    (next.items as usize, next.regions as usize)
                });
            (step.items, step.regions) = (items.len() as u32, regions.len() as u32);
            let paint = &self.fragments[step.index as usize];
            if again.binary_search(&step.index).is_ok() {
                emit(
                    (paint, step.phase),
                    &self.hidden,
                    resource_updates,
                    Some(mirror),
                    &mut properties,
                    (&mut items, &mut regions),
                );
                counts.display_items_rebuilt += items.len() as u64 - u64::from(step.items);
                counts.hit_regions_rebuilt += regions.len() as u64 - u64::from(step.regions);
                continue;
            }
            items.extend(
                old_items[item..item_end]
                    .iter()
                    .map(|item| at_version(item, resource_updates)),
            );
            if same_paths {
                regions.extend_from_slice(&old_regions[region..region_end]);
                continue;
            }
            for region in &old_regions[region..region_end] {
                // The DOM around a fragment can change without the fragment.
                let target = hit_target(&paint.fragment, region.scrollbar.is_some(), mirror)?;
                regions.push(HitRegion {
                    target,
                    listeners: mirror.path_listeners(target),
                    ..region.clone()
                });
            }
        }
        frame.display_list = Arc::new(items);
        frame.hit_test.regions = regions.into();
        Some((frame, counts))
    }
}

/// Whether the walk goes the same way with `new` in place of the fragment, so
/// that no other fragment draws anything else.
fn redraws_alone(paint: &PaintFragment, new: &Fragment) -> bool {
    let old = &*paint.fragment;
    let Fragment {
        id: _,
        owner,
        kind,
        parent,
        containing_block,
        children,
        border_box,
        ink_overflow: _,
        padding,
        border,
        margin,
        scroll,
        sticky,
        content,
        style,
    } = new;
    // An image or a path adds property nodes as it is drawn.
    let draws_plainly = |content: &FragmentContent| {
        matches!(
            content,
            FragmentContent::None
                | FragmentContent::Cells(_)
                | FragmentContent::Collapsed(_)
                | FragmentContent::EditingRect(_)
                | FragmentContent::Text(_)
        )
    };
    let places_others =
        !paint.plain || matches!(kind, FragmentKind::Viewport | FragmentKind::Group);
    *owner == old.owner
        && *kind == old.kind
        && *parent == old.parent
        && *containing_block == old.containing_block
        && *children == old.children
        && (*border_box == old.border_box || !places_others)
        && *padding == old.padding
        && *border == old.border
        && *margin == old.margin
        && same_scroll(old.scroll.as_deref(), scroll.as_deref())
        && same_sticky(old.sticky, *sticky)
        && draws_plainly(content)
        && draws_plainly(&old.content)
        && style.text_shadows.is_empty()
        && (*style == old.style || only_moves(&old.style, style))
}

/// Whether two scroll frames differ at most in how much they hold.
fn same_scroll(old: Option<&ScrollFrame>, new: Option<&ScrollFrame>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => {
            let content = old.content;
            *old == ScrollFrame { content, ..*new }
        }
        _ => old.is_none() && new.is_none(),
    }
}

/// Whether two boxes stick alike, at most in another area.
fn same_sticky(old: Option<StickyConstraints>, new: Option<StickyConstraints>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => {
            let containing_rect = old.containing_rect;
            old == StickyConstraints {
                containing_rect,
                ..new
            }
        }
        _ => old.is_none() && new.is_none(),
    }
}

/// Whether two styles differ only in where the transform moves the box, which
/// has one before and after.
fn only_moves(old: &PaintValues, new: &PaintValues) -> bool {
    old.transform.is_some()
        && new.transform.is_some()
        && new.animations.is_empty()
        && *old
            == PaintValues {
                transform: old.transform,
                transform_origin: old.transform_origin,
                transform_reference: old.transform_reference,
                ..new.clone()
            }
}

/// The item in a frame with the resources of `updates`, which a canvas names.
fn at_version(item: &DisplayItem, updates: ResourceSeq) -> DisplayItem {
    let mut item = item.clone();
    if let Primitive::Image(image) = &mut item.primitive
        && let ImageSource::Canvas { version, .. } = &mut image.source
    {
        *version = updates;
    }
    item
}
