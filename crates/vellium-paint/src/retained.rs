// SPDX-License-Identifier: MIT
//! The walk that built the last frame. An edit inside a paragraph changes what
//! a few fragments draw, and the next frame takes everything else from here.

use std::{collections::BTreeMap, ops::Range, sync::Arc};

use rustc_hash::FxHashSet;
use vellium_types::{DocumentId, DocumentNode, Point, render::ResourceSeq};

use crate::{
    DisplayItem, Frame, HitRegion, ImageSource, Primitive, PropertyRefs, ScrollId,
    frame::{Source, emit, hit_target},
    groups::{self, adds_nodes},
    input::*,
    properties::{Around, PropertyBuilder, ScrollAhead, TransformId, culled, own_transform},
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
    /// The fragments among which there is text that a background is clipped
    /// to.
    pub masks: Vec<Range<usize>>,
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

/// A line whose text and inline boxes are others now, as after a word went to
/// the next line. They follow the line in the walk.
#[derive(Debug)]
struct Relined {
    /// The place of the line, and of what was in it, before the change.
    line: usize,
    old: Range<usize>,
    new: usize,
}

impl Relined {
    /// Where a fragment that is still there has gone.
    fn place(relined: &[Self], index: usize) -> usize {
        let before = relined.iter().take_while(|change| change.line < index);
        before.fold(index, |at, change| at + change.new - change.old.len())
    }
}

impl Walk {
    /// The next frame, if all that differs from `last` is what the fragments
    /// among `changed`, or any without it, draw, what is in a line, the
    /// transforms they have, how much there is to scroll in them and how far
    /// they stick. `same_paths` says that no node has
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
        let mut relined: Vec<Relined> = Vec::new();
        let mut in_lines = Vec::new();
        for index in 0..self.fragments.len() {
            if relined.last().is_some_and(|line| line.old.contains(&index)) {
                continue;
            }
            let paint = &self.fragments[index];
            if !may_differ(&paint.id) {
                continue;
            }
            let fragment = tree.fragment(paint.id, paint.origin)?;
            if Arc::ptr_eq(&fragment, &paint.fragment) {
                continue;
            }
            if !redraws_alone(paint, &fragment)
                || self.masks.iter().any(|masks| masks.contains(&index))
                || fragment.border_box != paint.fragment.border_box
                    && groups::places_canvas(&self.fragments, index)
            {
                return None;
            }
            if fragment.children != paint.fragment.children {
                let old = index + 1..index + 1 + paint.fragment.children.len();
                let new = in_line(paint, &fragment, self.fragments.get(old.clone())?, tree)?;
                relined.push(Relined {
                    line: index,
                    old,
                    new: new.len(),
                });
                in_lines.push(new);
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
            self.fragments[index].fragment = fragment;
        }
        if !relined.is_empty() {
            for (change, new) in relined.iter().zip(in_lines).rev() {
                self.fragments.splice(change.old.clone(), new);
            }
            for index in &mut again {
                *index = Relined::place(&relined, *index as usize) as u32;
            }
            for index in &mut grown {
                *index = Relined::place(&relined, *index);
            }
            for masks in &mut self.masks {
                let place = |index| Relined::place(&relined, index);
                *masks = place(masks.start)..place(masks.end);
            }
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
            && relined.is_empty()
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
        let old_steps = std::mem::take(&mut self.steps);
        let mut steps = Vec::with_capacity(old_steps.len() + relined.len());
        // Puts out what a fragment draws and where it takes hits now.
        let mut draw = |index: usize,
                        phase,
                        steps: &mut Vec<Step>,
                        items: &mut Vec<DisplayItem>,
                        regions: &mut Vec<HitRegion>| {
            let (item, region) = (items.len(), regions.len());
            steps.push(Step {
                index: index as u32,
                phase,
                items: item as u32,
                regions: region as u32,
            });
            emit(
                (&self.fragments, index, phase),
                &self.hidden,
                resource_updates,
                (mirror, true),
                &mut properties,
                (items, regions),
            );
            counts.display_items_rebuilt += (items.len() - item) as u64;
            counts.hit_regions_rebuilt += (regions.len() - region) as u64;
            regions.len() > region
        };
        for (at, step) in old_steps.iter().enumerate() {
            let old = step.index as usize;
            if relined.iter().any(|change| change.old.contains(&old)) {
                continue;
            }
            let index = Relined::place(&relined, old);
            let (item, region) = (step.items as usize, step.regions as usize);
            let (item_end, region_end) = old_steps
                .get(at + 1)
                .map_or((old_items.len(), old_regions.len()), |next| {
                    (next.items as usize, next.regions as usize)
                });
            if again.binary_search(&(index as u32)).is_ok() {
                draw(index, step.phase, &mut steps, &mut items, &mut regions);
            } else {
                steps.push(Step {
                    index: index as u32,
                    phase: step.phase,
                    items: items.len() as u32,
                    regions: regions.len() as u32,
                });
                items.extend(
                    old_items[item..item_end]
                        .iter()
                        .map(|item| at_version(item, resource_updates)),
                );
                if same_paths {
                    regions.extend_from_slice(&old_regions[region..region_end]);
                } else {
                    let paint = &self.fragments[index];
                    for region in &old_regions[region..region_end] {
                        // The DOM around a fragment can change without the fragment.
                        let target =
                            hit_target(&paint.fragment, region.scrollbar.is_some(), mirror)?;
                        regions.push(HitRegion {
                            target,
                            listeners: mirror.path_listeners(target),
                            ..region.clone()
                        });
                    }
                }
            }
            let Some(change) = relined.iter().find(|change| change.line == old) else {
                continue;
            };
            // What is in a line comes right after the line, in both passes.
            let phases: &[Phase] = match step.phase {
                Phase::Content => &[Phase::Decoration, Phase::Content],
                Phase::Outline => &[Phase::Outline],
                _ => &[],
            };
            for inner in index + 1..index + 1 + change.new {
                for &phase in phases {
                    let hit = draw(inner, phase, &mut steps, &mut items, &mut regions);
                    if matches!(phase, Phase::Decoration) && !hit {
                        // The DOM alone could give it a hit region.
                        return None;
                    }
                }
            }
        }
        self.steps = steps;
        frame.display_list = Arc::new(items);
        frame.hit_test.regions = regions.into();
        Some((frame, counts))
    }
}

/// The fragments in a line in place of the `old` ones, if all of them are
/// plain text and inline boxes with nothing in them. `None` if the walk may
/// treat them in another way than one after the other.
fn in_line(
    line: &PaintFragment,
    new: &Fragment,
    old: &[PaintFragment],
    tree: &mut impl Source,
) -> Option<Vec<PaintFragment>> {
    let refs = line.decoration;
    if new.kind != FragmentKind::Line || !line.plain || !new.style.visible {
        return None;
    }
    let known = old.iter().map(|paint| paint.id);
    if !known.eq(line.fragment.children.iter().copied())
        || !old
            .iter()
            .all(|paint| paint.fragment.parent == Some(line.id) && is_flat(&paint.fragment, refs))
    {
        return None;
    }
    let fragments = new.children.iter().map(|&id| {
        let fragment = tree.fragment(id, line.origin)?;
        let fits = fragment.id == id && fragment.parent == Some(line.id);
        (fits && is_flat(&fragment, refs)).then_some(PaintFragment {
            id,
            fragment,
            decoration: refs,
            content: refs,
            origin: line.origin,
            space: refs.transform,
            plain: true,
            will_move: line.will_move,
        })
    });
    fragments.collect()
}

/// Whether a fragment in a line with these properties takes them as they are,
/// and draws right after what is before it in the line.
fn is_flat(fragment: &Fragment, refs: PropertyRefs) -> bool {
    let style = &fragment.style;
    let mut properties = PropertyBuilder::new();
    let nodes = properties.node_count();
    matches!(fragment.kind, FragmentKind::Text | FragmentKind::Box)
        && matches!(
            fragment.content,
            FragmentContent::None | FragmentContent::Text(_)
        )
        && fragment.children.is_empty()
        && fragment.ink_overflow.is_none()
        && (fragment.kind == FragmentKind::Text || style.display == Display::Inline)
        && !matches!(style.display, Display::None | Display::InlineBlock)
        && style.visible
        && style.position == Position::Static
        && !style.floating
        && !style.flex_or_grid_item
        && !style.atomic
        && !style.creates_context()
        && style.inside.is_empty()
        && style.top_layer.is_none()
        && style.text_shadows.is_empty()
        && !adds_nodes(style)
        && style.scrollbars.is_none()
        && style.resize_grip.is_none()
        && properties.add(fragment, refs, Around::NOTHING, FragmentId(0))
            == Some((refs, refs, refs))
        && properties.node_count() == nodes
}

/// Whether the walk goes the same way with `new` in place of the fragment, so
/// that no fragment draws anything else but those in it.
fn redraws_alone(paint: &PaintFragment, new: &Fragment) -> bool {
    let old = &*paint.fragment;
    let Fragment {
        id: _,
        owner,
        kind,
        parent,
        containing_block,
        children: _,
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
                | FragmentContent::Marker(_)
                | FragmentContent::Text(_)
        )
    };
    let places_others =
        !paint.plain || matches!(kind, FragmentKind::Viewport | FragmentKind::Group);
    *owner == old.owner
        && *kind == old.kind
        && *parent == old.parent
        && *containing_block == old.containing_block
        && (*border_box == old.border_box || !places_others)
        && *padding == old.padding
        && *border == old.border
        && *margin == old.margin
        && same_scroll(old.scroll.as_deref(), scroll.as_deref())
        && same_sticky(old.sticky, *sticky)
        && draws_plainly(content)
        && draws_plainly(&old.content)
        && style.text_shadows.is_empty()
        && !adds_nodes(style)
        && !adds_nodes(&old.style)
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
