// SPDX-License-Identifier: MIT

use std::{
    cell::Cell,
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use style::properties::ComputedValues;
use style::values::specified::box_::ScrollbarGutter;
use vellium_mirror::Document;
use vellium_types::{
    NodeId, Point, Rect, Size,
    engine::{
        BoxMetrics, ProgressOf, ProgressRequest, Pseudo, ScrollAxis, ScrollProgress, StickyRoom,
    },
    fragment::{
        DisplayKind, Edges, Fragment, FragmentContent, FragmentId, FragmentKind, FragmentTree,
        GeometryBox, Position2D, PositionKind, PropertyValues, ScrollFrame, StickyConstraints,
    },
};

use crate::{
    boxes::is_space,
    css::length_of_inset,
    fragments::{Changes, inset},
    late::Missing,
    text_flow::union,
};

/// The box fragments of each element in tree order, leaving out `anonymous`
/// boxes, which layout generates for no element of their own.
#[derive(Debug, Default)]
pub(crate) struct BoxIndex {
    boxes: BTreeMap<NodeId, Vec<FragmentId>>,
    /// The blocks looked at for the areas of the inline boxes around them, and
    /// the cells for how far table rows scroll.
    pub looked: Cell<usize>,
    pub missing: Rc<Missing>,
}

/// A part of an element, with a fragment that tells the space it is in.
#[derive(Clone, Copy)]
pub(crate) struct Area<'a> {
    pub fragment: &'a Fragment,
    pub rect: Rect,
    /// Whether it is in the fragment, and scrolls with what else is there.
    pub inside: bool,
    /// The block that an inline box goes on over here.
    pub block: Option<NodeId>,
}

impl<'a> Area<'a> {
    pub fn own(fragment: &'a Fragment, rect: Rect) -> Self {
        Self {
            fragment,
            rect,
            inside: false,
            block: None,
        }
    }

    /// The rect in the space of the fragment's own box.
    pub fn outer(&self) -> Rect {
        let mut rect = self.rect;
        if let Some(scroll) = self.fragment.scroll.as_deref().filter(|_| self.inside) {
            rect.origin.x -= scroll.offset.x;
            rect.origin.y -= scroll.offset.y;
        }
        rect
    }
}

impl BoxIndex {
    pub fn update(
        &mut self,
        tree: &FragmentTree,
        changes: &Changes,
        anonymous: &BTreeSet<FragmentId>,
    ) {
        let is_box = |kind| {
            matches!(
                kind,
                FragmentKind::Box | FragmentKind::Replaced | FragmentKind::EmbeddedDocument
            )
        };
        // An id can pass from an element's box to an anonymous one.
        let left = changes
            .made_boxes
            .iter()
            .map(FragmentId)
            .filter(|id| anonymous.contains(id))
            .filter_map(|id| tree.nodes.get(&id));
        let removed = changes.removed.iter().map(AsRef::as_ref);
        let removed = removed.filter(|fragment: &&Fragment| is_box(fragment.kind));
        for fragment in removed.chain(left) {
            if let Some(boxes) = self.boxes.get_mut(&fragment.owner) {
                boxes.retain(|&id| id != fragment.id);
                if boxes.is_empty() {
                    self.boxes.remove(&fragment.owner);
                }
            }
        }
        let mut reordered = BTreeSet::new();
        for id in changes.made_boxes.iter().map(FragmentId) {
            let Some(fragment) = tree.nodes.get(&id) else {
                continue;
            };
            if !is_box(fragment.kind) || anonymous.contains(&id) {
                continue;
            }
            let boxes = self.boxes.entry(fragment.owner).or_default();
            if !boxes.contains(&id) {
                boxes.push(id);
            }
            if boxes.len() > 1 {
                reordered.insert(fragment.owner);
            }
        }
        for owner in reordered {
            let boxes = self.boxes.get_mut(&owner).expect("an indexed element");
            let mut ways = ways_to(tree, boxes);
            ways.sort_by(|(a, _), (b, _)| in_tree_order(tree, a, b));
            *boxes = ways.into_iter().map(|(_, id)| id).collect();
        }
    }
}

/// The fragments on the way to each of some others, from one that is around all of
/// them.
fn ways_to(tree: &FragmentTree, ids: &[FragmentId]) -> Vec<(Vec<FragmentId>, FragmentId)> {
    let mut ways: Vec<_> = ids.iter().map(|&id| (vec![id], id)).collect();
    // The parts of an inline box are as deep as each other, and mostly in the lines of
    // one paragraph. The ways of others go on up to the root.
    loop {
        let mut goes_on = false;
        for (way, _) in &mut ways {
            if let Some(parent) = tree.nodes[&way[way.len() - 1]].parent {
                way.push(parent);
                goes_on = true;
            }
        }
        let meet = ways.windows(2).all(|pair| {
            let [a, b] = [&pair[0].0, &pair[1].0];
            a.len() == b.len() && a.last() == b.last()
        });
        if meet || !goes_on {
            break;
        }
    }
    for (way, _) in &mut ways {
        way.reverse();
    }
    ways
}

/// Orders two fragments by where their ways part. The children there can be all
/// blocks of a page, so this looks at no others.
fn in_tree_order(tree: &FragmentTree, a: &[FragmentId], b: &[FragmentId]) -> Ordering {
    let shared = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let (Some(first), Some(second)) = (a.get(shared), b.get(shared)) else {
        return a.len().cmp(&b.len());
    };
    let Some(around) = shared.checked_sub(1).map(|last| &tree.nodes[&a[last]]) else {
        return Ordering::Equal;
    };
    let mut children = around.children.iter();
    match children.find(|&id| id == first || id == second) {
        Some(id) if id == first => Ordering::Less,
        Some(_) => Ordering::Greater,
        None => Ordering::Equal,
    }
}

/// Whether an element takes no place in the inline box around it.
fn leaves_line(css: &ComputedValues) -> bool {
    let display = css.get_display();
    // Without a box, an element has no position and does not float.
    display.is_none()
        || !display.is_contents()
            && (css.get_box().position.is_absolutely_positioned()
                || css.get_box().float.is_floating())
}

/// One line's piece of an inline element, which has no margins of its own.
pub(crate) fn is_inline_slice(fragment: &Fragment) -> bool {
    fragment.style.stacking.display == DisplayKind::Inline
        && !fragment.kind.is_replaced()
        && fragment.kind != FragmentKind::Viewport
}

/// The properties of the box that decides whether a fragment has a depth,
/// `None` if that is an inline box, which never gives it one. In Chromium it is
/// its parent's box and not its containing block. Lines, groups and anonymous
/// boxes pass on what is around them.
pub(crate) fn around<'a>(
    tree: &'a FragmentTree,
    fragment: &'a Fragment,
) -> Option<&'a PropertyValues> {
    if fragment.style.properties.in_inline {
        return None;
    }
    let parent = |fragment: &&Fragment| tree.nodes.get(&fragment.parent?);
    let mut boxes = std::iter::successors(parent(&fragment), parent)
        .filter(|fragment| {
            !matches!(
                fragment.kind,
                FragmentKind::Line | FragmentKind::Text | FragmentKind::Group
            )
        })
        .peekable();
    while let Some(around) = boxes.next() {
        let anonymous = around.kind == FragmentKind::Box
            && boxes
                .peek()
                .is_some_and(|outer| outer.owner == around.owner);
        if !anonymous {
            return Some(&around.style.properties);
        }
    }
    None
}

pub(crate) struct Geometry<'a> {
    pub document: &'a Document,
    pub tree: &'a FragmentTree,
    pub index: &'a BoxIndex,
}

impl<'a> Geometry<'a> {
    pub fn boxes(&self, owner: NodeId) -> impl Iterator<Item = &'a Fragment> + Clone + use<'a> {
        let nodes = &self.tree.nodes;
        let boxes = self.index.boxes.get(&owner);
        if boxes.is_none() {
            self.index.missing.node(owner);
        }
        boxes.into_iter().flatten().map(|id| &nodes[id])
    }

    /// How far a table row or row group without a box reaches with the cells in
    /// it. `around` is the fragment it is in, and `rect` its place there.
    pub fn part_overflow(&self, owner: NodeId, around: FragmentId, rect: Rect) -> Rect {
        let looked = &self.index.looked;
        let mut all = rect;
        let mut add = |cell: &Fragment, groups: Point, is_own: bool| {
            // Nothing scrolls what `visibility: collapse` hides, but the row itself.
            let is_hidden = cell.style.properties.clip_rect == Some(Rect::default());
            if is_hidden && (!is_own || cell.border_box.size.width == 0.0) {
                return;
            }
            looked.set(looked.get() + 1);
            let mut own = cell.border_box;
            if cell.scroll.is_none() {
                own = union(own, cell.scrollable_overflow);
            }
            own.origin = own.origin.offset(groups);
            all = union(all, own);
        };
        // The rows of a long table are in groups, which have a place in it.
        let groups_around = |cell: &Fragment| {
            let mut groups = Point::default();
            let mut parent = cell.parent;
            while let Some(group) = parent.and_then(|id| self.tree.nodes.get(&id))
                && group.kind == FragmentKind::Group
                && group.id != around
            {
                groups = groups.offset(group.border_box.origin);
                parent = group.parent;
            }
            (groups, parent == Some(around))
        };
        let mut parts = BTreeSet::from([owner]);
        let mut pending = vec![owner];
        // Content that is in no cell of its own gets one around it.
        let mut loose = false;
        while let Some(part) = pending.pop() {
            for &child in &*self.document.flat_children(part) {
                let mut boxes = self.boxes(child).peekable();
                if boxes.peek().is_some() {
                    boxes.for_each(|cell| {
                        let (groups, is_in) = groups_around(cell);
                        loose |= !is_in;
                        add(cell, groups, part == owner);
                    });
                } else if self.document.is_text(child) {
                    loose |= !is_space(self.document, child);
                } else {
                    loose |= self.document.html_element(child) == Some("br");
                    parts.insert(child);
                    pending.push(child);
                }
            }
        }
        // Such a cell is right in the box around the part.
        if loose && let Some(around) = self.tree.nodes.get(&around) {
            for child in &around.children {
                looked.set(looked.get() + 1);
                let child = self.tree.nodes.get(child);
                child
                    .filter(|child| parts.contains(&child.owner))
                    .into_iter()
                    .for_each(|cell| add(cell, Point::default(), cell.owner == owner));
            }
        }
        all
    }

    /// The first box of the `::before` or `::after` of an element.
    fn pseudo_box(&self, owner: NodeId, pseudo: Pseudo) -> Option<&'a Fragment> {
        let kind = match pseudo {
            Pseudo::Before => FragmentKind::Before,
            Pseudo::After => FragmentKind::After,
            _ => return None,
        };
        let mut inside: Vec<_> = self.boxes(owner).collect();
        inside.reverse();
        while let Some(fragment) = inside.pop() {
            if fragment.owner == owner && fragment.kind == kind {
                return Some(fragment);
            }
            let children = fragment.children.iter().rev();
            let children = children.filter_map(|id| self.tree.nodes.get(id));
            inside.extend(children.filter(|child| child.owner == owner));
        }
        None
    }

    /// The areas an element covers, each with a fragment in whose space it is.
    pub fn areas(&self, owner: NodeId) -> Vec<(&'a Fragment, Rect)> {
        let areas = self.placed_areas(owner).into_iter();
        areas.map(|area| (area.fragment, area.outer())).collect()
    }

    /// The areas an element covers. Those of an inline box go on over the
    /// blocks in it, as wide as the block around them, though the blocks are
    /// not in its fragments.
    pub fn placed_areas(&self, owner: NodeId) -> Vec<Area<'a>> {
        let boxes = self.boxes(owner);
        let mut areas: Vec<_> = boxes.map(|f| Area::own(f, f.border_box)).collect();
        if self.is_inline_box(owner) {
            let slices = areas.len();
            self.add_blocks(owner, Point::default(), &mut areas);
            if areas.len() > slices {
                let top = |area: &Area<'_>| self.tree.resolve(area.fragment.id, area.rect).origin.y;
                areas.sort_by(|a, b| top(a).total_cmp(&top(b)));
            }
        }
        areas
    }

    /// How far `position: relative` moves an element from where it was.
    fn relative_offset(&self, owner: NodeId, css: &ComputedValues) -> Point {
        use crate::css::stylo::{InsetVal, Position};
        if css.get_box().position != Position::Relative || css.get_display().is_contents() {
            return Point::default();
        }
        let around = std::iter::successors(self.document.flat_parent(owner), |&node| {
            self.document.flat_parent(node)
        })
        .find_map(|node| self.boxes(node).find(|f| !is_inline_slice(f)));
        let basis = around.map_or(Size::default(), |around| {
            inset(usable_padding_box(around), around.padding).size
        });
        let rtl = around
            .and_then(|around| self.document.computed_style(around.owner))
            .is_some_and(|css| *css.get_direction() == style::computed_values::direction::T::Rtl);
        let inset = css.get_position();
        let resolve = |value: &InsetVal, basis: f32| {
            let basis = style::values::computed::CSSPixelLength::new(basis);
            length_of_inset(value).map(|value| value.resolve(basis).px())
        };
        let left = resolve(&inset.left, basis.width);
        let right = resolve(&inset.right, basis.width).map(|right| -right);
        Point {
            x: if rtl { right.or(left) } else { left.or(right) }.unwrap_or_default(),
            y: resolve(&inset.top, basis.height)
                .or_else(|| resolve(&inset.bottom, basis.height).map(|bottom| -bottom))
                .unwrap_or_default(),
        }
    }

    pub fn is_inline_box(&self, owner: NodeId) -> bool {
        use style::values::specified::box_::{DisplayInside, DisplayOutside};
        self.document.computed_style(owner).is_some_and(|css| {
            let display = css.get_display();
            display.outside() == DisplayOutside::Inline && display.inside() == DisplayInside::Flow
        })
    }

    /// The inline boxes that go on over a block.
    pub fn inline_boxes_around(&self, block: &Fragment) -> impl Iterator<Item = NodeId> + use<'a> {
        let document = self.document;
        let contents = |node: &NodeId| {
            document
                .computed_style(*node)
                .is_some_and(|css| css.get_display().is_contents())
        };
        let this = Geometry { ..*self };
        let first = (!is_inline_slice(block)).then_some(block.owner);
        std::iter::successors(first, move |&node| document.flat_parent(node))
            .skip(1)
            .take_while(move |node| this.is_inline_box(*node) || contents(node))
    }

    /// Adds the areas of the blocks in the flow of an inline box.
    /// `moved` is how far relative inline boxes around it move them.
    fn add_blocks(&self, owner: NodeId, moved: Point, areas: &mut Vec<Area<'a>>) {
        let moved = self.moved_in(owner, moved);
        for &child in &*self.document.flat_children(owner) {
            let Some(css) = self.document.computed_style(child) else {
                continue;
            };
            if leaves_line(&css) {
                continue;
            }
            if css.get_display().is_contents() || self.is_inline_box(child) {
                self.add_blocks(child, moved, areas);
            } else {
                areas.extend(self.block_area(child, &css, moved));
            }
        }
    }

    /// Adds how far an inline box moves what is in it to how far those around
    /// it do.
    fn moved_in(&self, owner: NodeId, moved: Point) -> Point {
        match self.document.computed_style(owner) {
            Some(css) => moved.offset(self.relative_offset(owner, &css)),
            None => moved,
        }
    }

    /// The area of one block in the flow of an inline box, if it is in it.
    pub fn area_in(&self, inline: NodeId, block: NodeId) -> Option<Area<'a>> {
        let css = self.document.computed_style(block)?;
        if leaves_line(&css) || css.get_display().is_contents() || self.is_inline_box(block) {
            return None;
        }
        let mut between = Vec::new();
        let mut node = block;
        while node != inline {
            node = self.document.flat_parent(node)?;
            let css = self.document.computed_style(node)?;
            let around = css.get_display().is_contents() || self.is_inline_box(node);
            if leaves_line(&css) || !around {
                return None;
            }
            between.push(node);
        }
        let around = between.into_iter().rev();
        let moved = around.fold(Point::default(), |moved, node| self.moved_in(node, moved));
        self.block_area(block, &css, moved)
    }

    /// The area that an inline box covers for a block in its flow.
    fn block_area(&self, node: NodeId, css: &ComputedValues, moved: Point) -> Option<Area<'a>> {
        use style::values::specified::box_::DisplayOutside;
        self.index.looked.set(self.index.looked.get() + 1);
        // Parts of a table are in one on the line there.
        if matches!(
            css.get_display().outside(),
            DisplayOutside::Inline | DisplayOutside::InternalTable | DisplayOutside::TableCaption
        ) {
            return None;
        }
        let block = self.boxes(node).next()?;
        let around = self.around_block(block)?;
        let [left, width] = Self::content_across(around);
        // Both can be in a group of their own.
        let shift = self.tree.origin(around.id).x - self.tree.origin(block.id).x;
        let mut area = block.border_box;
        // A relative block moves without the area around it.
        area.origin.y -= self.relative_offset(node, css).y;
        area.origin.x = left + shift + moved.x;
        area.size.width = width;
        if area.size.height == 0.0 {
            area.size.width = 0.0;
        }
        // Nor does its transform change that area.
        if !takes_transform(block) {
            return Some(Area {
                block: Some(node),
                ..Area::own(block, area)
            });
        }
        area = self.tree.resolve(block.id, area);
        let start = self.tree.origin(around.id);
        area.origin.x -= start.x;
        area.origin.y -= start.y;
        Some(Area {
            fragment: around,
            rect: area,
            inside: true,
            block: Some(node),
        })
    }

    /// Where the content box of a box starts, and how wide it is.
    pub fn content_across(fragment: &Fragment) -> [f32; 2] {
        let content = inset(usable_padding_box(fragment), fragment.padding);
        [content.origin.x, content.size.width]
    }

    /// The box whose content box a block is in.
    fn around_block(&self, block: &Fragment) -> Option<&'a Fragment> {
        self.ancestors(block)
            .find(|around| around.kind != FragmentKind::Group)
    }

    pub fn ancestors(&self, fragment: &Fragment) -> impl Iterator<Item = &'a Fragment> + use<'a> {
        let tree = self.tree;
        std::iter::successors(
            fragment.parent.and_then(|id| tree.nodes.get(&id)),
            move |f| f.parent.and_then(|id| tree.nodes.get(&id)),
        )
    }

    pub fn viewport(&self) -> &'a Fragment {
        &self.tree.nodes[&self.tree.root]
    }

    /// How far the box of an element is scrolled, or the scroller around it with
    /// the place that a subject has in there. `drawn` is where an element
    /// without a box of its own is, in the space of a fragment around it.
    pub(crate) fn scroll_progress(
        &self,
        request: ProgressRequest,
        drawn: Option<(&'a Fragment, Rect)>,
    ) -> Option<ScrollProgress> {
        let ProgressRequest {
            node,
            of,
            horizontal,
        } = request;
        let scrolls = |f: &&Fragment| {
            let scroll = f.scroll.as_deref();
            scroll.is_some_and(|s| s.scroll_x || s.scroll_y) && !f.kind.is_replaced()
        };
        let around = |first: &'a Fragment| {
            let mut inner = first;
            while let Some(parent) = inner.parent.filter(|_| !self.is_root_fixed(inner)) {
                // What is placed absolutely does not scroll with all that it is in.
                let outside = inner.style.stacking.position;
                let outside = matches!(outside, PositionKind::Absolute | PositionKind::Fixed);
                let holder = inner.containing_block.filter(|_| outside);
                let Some(around) = self.tree.nodes.get(&holder.unwrap_or(parent)) else {
                    break;
                };
                if scrolls(&around) {
                    return around;
                }
                inner = around;
            }
            self.viewport()
        };
        // The fragment that something without a box is in can be the scroller.
        let within = |fragment: &'a Fragment| {
            Some(fragment)
                .filter(scrolls)
                .unwrap_or_else(|| around(fragment))
        };
        let sticks = |fragment: &'a Fragment| {
            let mut inside = std::iter::once(fragment).chain(self.ancestors(fragment));
            inside.find(|f| f.sticky.is_some())
        };
        let (scroller, subject, sticky) = match of {
            ProgressOf::Scroller => {
                let own = if node == self.document.root() {
                    Some(self.viewport())
                } else {
                    self.boxes(node).next()
                };
                (own.filter(scrolls)?, Rect::default(), None)
            }
            ProgressOf::Subject => {
                let areas = self.areas(node);
                if let Some(&(first, _)) = areas.first() {
                    let resolved = areas.iter();
                    let resolved = resolved.map(|(f, area)| self.tree.resolve(f.id, *area));
                    let mut area = bounding(resolved);
                    if is_inline_slice(first)
                        && let Some(origin) = self.text_origin(first)
                    {
                        area.origin = origin;
                    }
                    (around(first), area, sticks(first))
                } else {
                    let (fragment, rect) = drawn?;
                    let area = self.tree.resolve(fragment.id, rect);
                    (within(fragment), area, sticks(fragment))
                }
            }
            ProgressOf::Part(pseudo) => {
                let part = self.pseudo_box(node, pseudo)?;
                let area = self.tree.resolve(part.id, part.border_box);
                (around(part), area, sticks(part))
            }
            ProgressOf::Around(None) => {
                let scroller = if let Some(first) = self.boxes(node).next() {
                    around(first)
                } else {
                    let mut parents =
                        std::iter::successors(self.document.flat_parent(node), |&id| {
                            self.document.flat_parent(id)
                        });
                    within(parents.find_map(|id| self.boxes(id).next())?)
                };
                (scroller, Rect::default(), None)
            }
            ProgressOf::Around(Some(pseudo)) => {
                let part = self.pseudo_box(node, pseudo)?;
                (around(part), Rect::default(), None)
            }
        };
        let frame = scroller.scroll.as_deref()?;
        let port = self.tree.resolve(scroller.id, frame.scrollport);
        let reach = self.tree.resolve(scroller.id, frame.reachable());
        let sticky = sticky.and_then(|item| {
            let sticky = item.sticky.as_deref()?;
            let own = self.tree.resolve(item.id, item.border_box);
            let around = self.tree.resolve(item.id, sticky.containing_rect);
            (sticky.scroll_owner == frame.owner).then_some((sticky.insets, own, around))
        });
        let along = |r: Rect| {
            if horizontal {
                (r.origin.x, r.size.width)
            } else {
                (r.origin.y, r.size.height)
            }
        };
        let [port, reach, subject] = [port, reach, subject].map(along);
        let sticky = sticky.map(|(insets, own, around)| {
            let (own, around) = (along(own), along(around));
            // Without the padding, which only counts for where it sticks.
            let inside = scroller.padding;
            let insets = if horizontal {
                [(insets.left, inside.left), (insets.right, inside.right)]
            } else {
                [(insets.top, inside.top), (insets.bottom, inside.bottom)]
            };
            StickyRoom {
                insets: insets.map(|(inset, padding)| inset.map(|inset| inset - padding)),
                size: own.1,
                back: own.0 - around.0,
                forth: around.0 + around.1 - own.0 - own.1,
            }
        });
        // In content that starts at the right the offsets count from there and
        // the subject from the left, as in Chromium.
        let offset = if horizontal {
            frame.offset.x
        } else {
            frame.offset.y
        };
        Some(ScrollProgress {
            scroller: frame.owner,
            axis: ScrollAxis {
                offset: offset.abs(),
                range: (reach.1 - port.1).max(0.0),
                port: port.1,
                start: subject.0 - reach.0,
                size: subject.1,
                sticky,
            },
        })
    }

    /// Where the box starts that an inline box is in, which is where Chromium
    /// has a timeline look for it: the block around it or, beside other blocks,
    /// the unnamed one around its lines.
    fn text_origin(&self, slice: &Fragment) -> Option<Point> {
        let mut line = slice;
        let block = loop {
            let around = self.tree.nodes.get(&line.parent?)?;
            let is_box = !matches!(around.kind, FragmentKind::Line | FragmentKind::Text);
            if is_box && !is_inline_slice(around) {
                break around;
            }
            line = around;
        };
        let is_block = |child: &Fragment| {
            let stacking = &child.style.stacking;
            let outside = matches!(
                stacking.position,
                PositionKind::Absolute | PositionKind::Fixed
            );
            !matches!(child.kind, FragmentKind::Line | FragmentKind::Text)
                && !stacking.floating
                && !outside
        };
        let children = block.children.iter();
        let children: Vec<_> = children.filter_map(|id| self.tree.nodes.get(id)).collect();
        let mut origin = self.tree.resolve(block.id, block.border_box).origin;
        if children.iter().any(|child| is_block(child)) {
            let at = children.iter().position(|child| child.id == line.id)?;
            let before = children[..at].iter().rposition(|child| is_block(child));
            let mut lines = children[before.map_or(0, |at| at + 1)..=at].iter();
            let first = lines.find(|child| child.kind == FragmentKind::Line)?;
            let content = inset(usable_padding_box(block), block.padding);
            origin.x = self.tree.resolve(block.id, content).origin.x;
            origin.y = self.tree.resolve(block.id, first.border_box).origin.y;
        }
        Some(origin)
    }

    /// A rectangle in the space of `fragment`, in the client's.
    pub fn client_rect(&self, fragment: &Fragment, rect: Rect) -> Rect {
        self.rect_within(fragment, rect, None)
    }

    /// [`Self::client_rect`] for what shows in the box `within`, before its
    /// transform, or in the client without one.
    pub(crate) fn rect_within(
        &self,
        fragment: &Fragment,
        rect: Rect,
        within: Option<FragmentId>,
    ) -> Rect {
        let origin = self.space(fragment).offset(rect.origin);
        self.document_rect(fragment, Rect { origin, ..rect }, within)
    }

    /// Where the space of what is in a fragment starts in the document. Text
    /// can sit right in a group, in the group's own space.
    fn space(&self, fragment: &Fragment) -> Point {
        let origin = self.tree.origin(fragment.id);
        if fragment.kind == FragmentKind::Group {
            FragmentTree::inside(origin, fragment)
        } else {
            origin
        }
    }

    /// [`Self::rect_within`] for a rect already in the document's space.
    pub(crate) fn document_rect(
        &self,
        fragment: &Fragment,
        rect: Rect,
        within: Option<FragmentId>,
    ) -> Rect {
        let rect = euclid::rect(
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        );
        let transform = self.transform_within(fragment, within);
        let seen = transform.outer_transformed_rect(&rect).unwrap_or_else(|| {
            // As in Chromium, what a perspective puts behind the eye has the
            // place that the same division gives.
            let corners = [
                rect.min(),
                euclid::point2(rect.max_x(), rect.min_y()),
                euclid::point2(rect.min_x(), rect.max_y()),
                rect.max(),
            ];
            let corners = corners.map(|corner| {
                let to = transform.transform_point2d_homogeneous(corner);
                let by = if to.w.is_normal() { to.w } else { 1.0 };
                euclid::point2(to.x / by, to.y / by)
            });
            euclid::default::Rect::from_points(corners)
        });
        Rect::new(
            seen.origin.x,
            seen.origin.y,
            seen.size.width,
            seen.size.height,
        )
    }

    pub fn document_point(&self, fragment: &Fragment, point: Point) -> Option<Point> {
        let plane = self.client_plane(fragment);
        let point = plane
            .inverse()?
            .transform_point2d(euclid::point2(point.x, point.y))?;
        Some(Point {
            x: point.x,
            y: point.y,
        })
    }

    /// The point in the coordinates of the fragment's (scrolled) content.
    pub(crate) fn content_point(&self, fragment: &Fragment, point: Point) -> Option<Point> {
        let scroll = fragment.scroll.as_deref().map(|frame| frame.offset);
        let point = self.document_point(fragment, point)?;
        Some(point.offset(scroll.unwrap_or_default()))
    }

    /// The grip of a resizable box at a client point: the box's size, the size
    /// that `width` and `height` set, the axes that can change, the side that
    /// the grip is on, and the matrix from the client to the box.
    pub(crate) fn resize_grip(&self, owner: NodeId, point: Point) -> Option<String> {
        use crate::css::stylo::BoxSizing;
        use style::values::computed::Resize;
        let (fragment, side) = self.boxes(owner).find_map(|fragment| {
            let grip = fragment.style.box_paint.resize_grip?;
            Some((fragment, grip))
        })?;
        let local = self.document_point(fragment, point)?;
        let padding_box = self
            .tree
            .resolve(fragment.id, inset(fragment.border_box, fragment.border));
        if !side.area(padding_box).contains(local) {
            return None;
        }
        let css = self.document.computed_style(owner)?;
        let border_box = fragment.border_box.size;
        let own = if *css.get_box_sizing() == BoxSizing::BorderBox {
            border_box
        } else {
            let inside = inset(fragment.border_box, fragment.border);
            // The scrollbars are in it, as `width` has room for them.
            inset(inside, fragment.padding).size
        };
        let (x, y) = match css.get_box().resize {
            Resize::None => return None,
            Resize::Both => (true, true),
            Resize::Horizontal | Resize::Inline => (true, false),
            Resize::Vertical | Resize::Block => (false, true),
        };
        let left = side == vellium_types::fragment::ResizeGrip::Left;
        let m = self.client_plane(fragment).inverse()?;
        Some(format!(
            r#"{{"box":[{},{}],"own":[{},{}],"axes":[{x},{y}],"left":{left},"map":[{},{},{},{},{},{},{},{},{}]}}"#,
            border_box.width,
            border_box.height,
            own.width,
            own.height,
            m.m11,
            m.m21,
            m.m41,
            m.m12,
            m.m22,
            m.m42,
            m.m14,
            m.m24,
            m.m44,
        ))
    }

    /// The projection on the fragment's own plane, including a 3D tilt.
    /// It maps from the space of the fragment's own geometry.
    pub(crate) fn client_plane(&self, fragment: &Fragment) -> euclid::default::Transform3D<f32> {
        let origin = self.space(fragment);
        let m = self.document_plane(fragment, None);
        if origin == Point::default() {
            return m;
        }
        euclid::default::Transform3D::translation(origin.x, origin.y, 0.0).then(&m)
    }

    /// [`Self::client_plane`] for points already in the document's space, to
    /// the box `within` as in [`Self::rect_within`].
    pub(crate) fn document_plane(
        &self,
        fragment: &Fragment,
        within: Option<FragmentId>,
    ) -> euclid::default::Transform3D<f32> {
        let m = self.transform_within(fragment, within);
        euclid::default::Transform3D::new(
            m.m11, m.m12, 0.0, m.m14, m.m21, m.m22, 0.0, m.m24, 0.0, 0.0, 1.0, 0.0, m.m41, m.m42,
            0.0, m.m44,
        )
    }

    /// How much larger than its own size a box shows at its top left corner,
    /// if a perspective makes that differ from one place to another or by how
    /// near the box is.
    pub(crate) fn perspective_scale(&self, fragment: &Fragment) -> Option<f32> {
        let transform = self.transform_within(fragment, None);
        if [transform.m14, transform.m24, transform.m44] == [0.0, 0.0, 1.0] {
            return None;
        }
        let corner = self.tree.resolve(fragment.id, fragment.border_box).origin;
        transform
            .outer_transformed_rect(&euclid::rect(corner.x, corner.y, 1.0, 1.0))
            .map(|unit| unit.size.width.max(unit.size.height))
    }

    /// Whether a box stays where it is when the page scrolls.
    fn is_root_fixed(&self, f: &Fragment) -> bool {
        f.style.stacking.position == PositionKind::Fixed
            && f.containing_block == Some(self.tree.root)
    }

    /// Maps from the document's space, so the boxes it reads are resolved, to
    /// the client or to the box `within`, before its transform.
    fn transform_within(
        &self,
        fragment: &Fragment,
        within: Option<FragmentId>,
    ) -> euclid::default::Transform3D<f32> {
        use euclid::default::Transform3D;
        let mut transform = Transform3D::<f32>::identity();
        // Where the space starts that the boxes up to the next group are in.
        let mut start = None;
        let flatten = |transform: &mut Transform3D<f32>| {
            (transform.m13, transform.m23, transform.m33, transform.m43) = (0.0, 0.0, 1.0, 0.0);
        };
        for (index, item) in std::iter::once(fragment)
            .chain(self.ancestors(fragment))
            .enumerate()
        {
            // To find it takes a walk up the tree, and few boxes need it.
            if item.kind == FragmentKind::Group {
                start = None;
            }
            let mut resolve = |rect: Rect| Rect {
                origin: start
                    .get_or_insert_with(|| self.tree.origin(item.id))
                    .offset(rect.origin),
                size: rect.size,
            };
            if index > 0 {
                if let Some(scroll) = &item.scroll {
                    let point = scroll.offset;
                    transform = transform.then_translate(euclid::vec3(-point.x, -point.y, 0.0));
                }
                if let Some(depth) = item
                    .style
                    .properties
                    .perspective
                    .filter(|depth| *depth > 0.0)
                {
                    let origin = reference_point(
                        resolve(item.border_box),
                        item.style.properties.perspective_origin,
                    );
                    transform = transform
                        .then_translate(euclid::vec3(-origin.x, -origin.y, 0.0))
                        .then(&Transform3D::perspective(depth.max(1.0)))
                        .then_translate(euclid::vec3(origin.x, origin.y, 0.0));
                    if !item.style.properties.keeps_depth() {
                        flatten(&mut transform);
                    }
                }
            }
            if within == Some(item.id) {
                break;
            }
            if takes_transform(item) {
                let props = &item.style.properties;
                if !props.transform.is_empty() {
                    let reference = resolve(transform_reference_box(item));
                    let origin = reference_point(reference, props.transform_origin);
                    let shift = euclid::vec3(origin.x, origin.y, props.transform_origin_z);
                    let local = own_transform(item);
                    transform = transform
                        .then_translate(-shift)
                        .then(&local)
                        .then_translate(shift);
                }
                let depth = [transform.m13, transform.m23, transform.m43];
                if depth != [0.0; 3]
                    && !around(self.tree, item).is_some_and(PropertyValues::has_depth_inside)
                {
                    flatten(&mut transform);
                }
            }
            let sticky = self.sticky(item);
            transform = transform.then_translate(euclid::vec3(sticky.x, sticky.y, 0.0));
            if self.is_root_fixed(item) {
                break;
            }
        }
        transform
    }

    /// How far a sticky box is from its place in the flow. Sticky boxes around
    /// it in the same scroller have moved it and the box it stays in already.
    pub(crate) fn sticky(&self, item: &Fragment) -> Point {
        let Some(sticky) = item.sticky.as_deref() else {
            return Point::default();
        };
        let Some((scroller, frame)) = self.ancestors(item).find_map(|f| {
            let frame = f.scroll.as_deref()?;
            (frame.owner == sticky.scroll_owner).then_some((f, frame))
        }) else {
            return Point::default();
        };
        let around: Vec<_> = self
            .ancestors(item)
            .take_while(|f| f.id != scroller.id)
            .filter_map(|f| Some((f, f.sticky.as_deref()?)))
            .collect();
        // Each one moves with those around it, so the outer ones come first.
        let moved = around
            .into_iter()
            .rev()
            .fold(Point::default(), |moved, (f, sticky)| {
                moved.offset(self.stuck(f, sticky, (scroller, frame), moved))
            });
        self.stuck(item, sticky, (scroller, frame), moved)
    }

    /// How far a sticky box goes in its scroller from where the ones around it
    /// have moved it.
    fn stuck(
        &self,
        item: &Fragment,
        sticky: &StickyConstraints,
        (scroller, frame): (&Fragment, &ScrollFrame),
        moved: Point,
    ) -> Point {
        let offset = frame.offset;
        let at = |mut rect: Rect| {
            rect.origin = rect.origin.offset(moved);
            rect
        };
        let bounds = at(self.tree.resolve(item.id, item.border_box));
        let parent = at(self.tree.resolve(item.id, sticky.containing_rect));
        let port = self.tree.resolve(scroller.id, frame.scrollport);
        Point {
            x: sticky_axis(
                bounds.origin.x,
                bounds.size.width,
                parent.origin.x,
                parent.max_x(),
                port.origin.x + offset.x,
                port.size.width,
                sticky.insets.left,
                sticky.insets.right,
            ),
            y: sticky_axis(
                bounds.origin.y,
                bounds.size.height,
                parent.origin.y,
                parent.max_y(),
                port.origin.y + offset.y,
                port.size.height,
                sticky.insets.top,
                sticky.insets.bottom,
            ),
        }
    }

    /// `part` stands for a table row or row group without a box.
    pub fn box_metrics(&self, owner: NodeId, part: Option<&Fragment>) -> BoxMetrics {
        let mut areas = self.areas(owner);
        areas.extend(part.map(|part| (part, part.border_box)));
        let Some(&(first, area)) = areas.first() else {
            return BoxMetrics::default();
        };
        let bounds = bounding(areas.iter().map(|&(f, area)| self.tree.resolve(f.id, area)));
        let offset_parent = self.offset_parent(owner, first);
        let parent = offset_parent.and_then(|id| self.boxes(id).next());
        let origin = parent.map_or(Point::default(), |f| {
            let is_body = self.document.html_element(f.owner) == Some("body");
            // Like Chromium, a body that is not positioned leaves its own place
            // in the offsets, from where the root element starts.
            if is_body && f.style.stacking.position == PositionKind::Static {
                let root = self.document.parent(f.owner);
                let root = root.and_then(|root| self.boxes(root).next());
                return root.map_or(Point::default(), |root| {
                    self.tree.resolve(root.id, root.border_box).origin
                });
            }
            // An inline element has no client area to leave its border out of,
            // and the body keeps its own.
            let border = if is_inline_slice(f) || is_body {
                Default::default()
            } else {
                self.part_border(f.owner).unwrap_or(f.border)
            };
            self.tree.resolve(f.id, inset(f.border_box, border)).origin
        });
        // The offsets have the shift of sticky boxes, but not scroll offsets.
        let top_left = std::iter::once(first)
            .chain(self.ancestors(first))
            .take_while(|f| parent.is_none_or(|parent| f.id != parent.id))
            .fold(self.tree.resolve(first.id, area).origin, |at, f| {
                at.offset(self.sticky(f))
            });
        let inline = self.is_inline_box(owner) && !first.kind.is_replaced();
        let html_root = self.document.html_element(owner) == Some("html")
            && self.document.quirks() != style::context::QuirksMode::Quirks;
        let quirks_body = self.document.html_element(owner) == Some("body")
            && self.document.quirks() == style::context::QuirksMode::Quirks;
        // Halves round up, also below zero.
        let round = |value: f32| (value + 0.5).floor() as i32;
        let css = self.document.computed_style(owner);
        let css = css.as_deref();
        let rtl = css
            .is_some_and(|css| *css.get_direction() == style::computed_values::direction::T::Rtl);
        let is_table = css.is_some_and(|css| {
            css.get_display().inside() == style::values::specified::box_::DisplayInside::Table
        });
        let collapses = is_table
            && css.is_some_and(|css| {
                *css.get_border_collapse() == style::computed_values::border_collapse::T::Collapse
            });
        // The borders of a table count in its client area.
        let client_size = |inside: f32, all: f32| match (inline, is_table) {
            (true, _) => 0,
            (_, true) => round(all),
            _ => round(inside),
        };
        // The legend counts as border for what is in a fieldset only.
        let border_top = match &first.content {
            FragmentContent::Legend(gap) => gap.border,
            _ => first.border.top,
        };
        let is_field = self.document.is_text_control(owner)
            && self.document.html_element(owner) == Some("input");
        let field_padding = if is_field {
            first.padding
        } else {
            Edges::default()
        };
        let client = if html_root || quirks_body {
            let viewport = self.viewport();
            let mut rect = viewport.border_box;
            if let Some(scroll) = &viewport.scroll {
                use vellium_types::fragment::Overflow;
                let [_, y] = viewport.style.box_paint.overflow;
                // Without `stable` there is only a gutter for a scrollbar.
                let html = if html_root {
                    Some(owner)
                } else {
                    self.document.flat_parent(owner)
                };
                let css = html.and_then(|html| self.document.computed_style(html));
                let stable = css.is_some_and(|css| {
                    css.get_scrollbar_gutter().contains(ScrollbarGutter::STABLE)
                });
                let taller = scroll.content.size.height > scroll.scrollport.size.height + 0.001;
                if !stable || y == Overflow::Scroll || y == Overflow::Auto && taller {
                    rect.size.width -= scroll.gutter.right;
                }
                rect.size.height -= scroll.gutter.bottom;
            }
            rect
        } else {
            let mut rect = usable_padding_box(first);
            // The text of a field scrolls between the paddings at its sides.
            rect.origin.x += field_padding.left;
            rect.size.width -= field_padding.left + field_padding.right;
            if collapses {
                // What a table scrolls starts inside of its shared borders and
                // reaches over those at the end.
                let edge = first.border_box;
                let start = if rtl { edge.origin.x } else { rect.origin.x };
                let end = if rtl { rect.max_x() } else { edge.max_x() };
                rect = Rect::new(
                    start,
                    rect.origin.y,
                    end - start,
                    edge.max_y() - rect.origin.y,
                );
            }
            rect
        };
        let client_height = match &first.content {
            FragmentContent::Legend(gap) => {
                let border = Edges {
                    top: gap.border,
                    ..first.border
                };
                usable_box_inside(first, border).size.height
            }
            _ => client.size.height,
        };
        let source = if html_root || quirks_body {
            self.viewport()
        } else {
            first
        };
        let scroll = source
            .scroll
            .as_deref()
            .map_or(source.scrollable_overflow, |frame| frame.content);
        // A scroll container can start at any edge, and what it cannot scroll
        // to is left out already. For others only the direction counts.
        let scrolls = source
            .scroll
            .as_deref()
            .is_some_and(|frame| frame.scroll_x || frame.scroll_y);
        let past = |edge: f32, start: f32, counts| match counts {
            true => (edge - start).max(0.0),
            false => 0.0,
        };
        let left = past(client.origin.x, scroll.origin.x, scrolls || rtl);
        let right = past(scroll.max_x(), client.max_x(), scrolls || !rtl);
        let top = past(client.origin.y, scroll.origin.y, scrolls);
        let bottom = past(scroll.max_y(), client.max_y(), true);
        let (right, bottom) = match &first.content {
            FragmentContent::Legend(gap) => (
                right.min(past(gap.content.width, client.size.width, true)),
                past(gap.content.height, client.size.height, true),
            ),
            _ => (right, bottom),
        };
        // A fieldset scrolls its contents in a box of their own, and is as wide and high
        // as with no scrollbar itself.
        let bars = first.scroll.as_deref().map(|scroll| scroll.gutter);
        let bars = bars.filter(|_| self.document.html_element(owner) == Some("fieldset"));
        let bars = bars.unwrap_or_default();
        BoxMetrics {
            offset_parent,
            offset_top: round(top_left.y - origin.y),
            offset_left: round(top_left.x - origin.x),
            offset_width: round(bounds.size.width),
            offset_height: round(bounds.size.height),
            client_top: if inline { 0 } else { round(border_top) },
            client_left: if inline {
                0
            } else {
                round(
                    first.border.left
                        + field_padding.left
                        + first
                            .scroll
                            .as_deref()
                            .map_or(0.0, |scroll| scroll.gutter.left)
                        - bars.left,
                )
            },
            client_width: client_size(
                client.size.width + bars.left + bars.right,
                first.border_box.size.width,
            ),
            client_height: client_size(client_height + bars.bottom, first.border_box.size.height),
            scroll_width: if inline {
                0
            } else {
                round(left + client.size.width + right)
            },
            scroll_height: if inline {
                0
            } else {
                // The line of a field that is too low for it does not scroll.
                let beyond = if is_field { 0.0 } else { top + bottom };
                round(client.size.height + beyond)
            },
        }
    }

    /// The borders in the style of a table row or row group, which has none but
    /// starts the offsets of the boxes in it inside of them, as in Chromium.
    fn part_border(&self, owner: NodeId) -> Option<Edges<f32>> {
        let css = self.document.computed_style(owner)?;
        crate::css::is_table_part(*css.get_display()).then(|| crate::paint::border_widths(&css))
    }

    /// The containing block that a relative inline box makes of its pieces, of
    /// which `piece` is one.
    fn inline_area(&self, piece: &Fragment) -> Rect {
        let rtl = piece
            .containing_block
            .and_then(|id| self.tree.nodes.get(&id))
            .and_then(|block| self.document.computed_style(block.owner))
            .is_some_and(|css| *css.get_direction() == style::computed_values::direction::T::Rtl);
        let inner = |piece: &Fragment| {
            self.tree
                .resolve(piece.id, inset(piece.border_box, piece.border))
        };
        let first = self.boxes(piece.owner).next().map_or(inner(piece), inner);
        let last = self.boxes(piece.owner).last().map_or(inner(piece), inner);
        let (start, end) = if rtl { (last, first) } else { (first, last) };
        Rect::new(
            start.origin.x,
            first.origin.y,
            (end.max_x() - start.origin.x).max(0.0),
            (last.max_y() - first.origin.y).max(0.0),
        )
    }

    fn offset_parent(&self, owner: NodeId, first: &Fragment) -> Option<NodeId> {
        if matches!(self.document.html_element(owner), Some("html" | "body")) {
            return None;
        }
        if first.style.stacking.position == PositionKind::Fixed {
            return first
                .containing_block
                .filter(|&id| id != self.tree.root)
                .and_then(|id| self.tree.nodes.get(&id))
                .map(|fragment| fragment.owner);
        }
        // Like Chromium, look through the flat tree. vellium-dom retargets the
        // result out of shadow trees the element is not in.
        std::iter::successors(self.document.flat_parent(owner), |id| {
            self.document.flat_parent(*id)
        })
        .find(|&id| {
            let Some(css) = self.document.computed_style(id) else {
                return false;
            };
            use style::values::specified::box_::DisplayInside;
            let display = css.get_display();
            if display.is_none() || display.is_contents() {
                return false;
            }
            self.document.html_element(id) == Some("body")
                || css.get_box().position != crate::css::stylo::Position::Static
                || crate::css::containing_block_claims(&css) != taffy::ContainingBlockClaims::NONE
                || (first.style.stacking.position == PositionKind::Static
                    && matches!(
                        display.inside(),
                        DisplayInside::Table | DisplayInside::TableCell
                    ))
        })
    }

    pub fn focus_scroll(&self, owner: NodeId) -> Vec<(NodeId, Point)> {
        let boxes = self.boxes(owner);
        let Some(first) = self.boxes(owner).next() else {
            return Vec::new();
        };
        let mut offsets = Vec::new();
        // How far the scrollers further in move what they show.
        let mut moved = Point::default();
        let mut child = first;
        for ancestor in self.ancestors(first) {
            if child.style.stacking.position == PositionKind::Fixed
                && child.containing_block == Some(self.tree.root)
            {
                break;
            }
            child = ancestor;
            let Some(frame) = ancestor.scroll.as_deref() else {
                continue;
            };
            let old = frame.offset;
            let port = self.tree.resolve(ancestor.id, frame.scrollport);
            // Where it shows, with its transforms and what is sticky around it.
            let shown = boxes
                .clone()
                .map(|f| self.rect_within(f, f.border_box, Some(ancestor.id)));
            let mut target = bounding(shown);
            target.origin = target.origin.offset(moved).offset(old);
            // Keyboard focus keeps a partially visible inline target in place.
            // In the block direction Chromium reveals the clipped edge. A
            // completely offscreen target is centered along the affected axis.
            let align = |start: f32, end: f32, origin: f32, size: f32, old: f32, block: bool| {
                let low = origin + old;
                let high = low + size;
                if end <= low || start >= high {
                    ((start + end - size) * 0.5 - origin).round()
                } else if block && start < low && end < high {
                    start - origin
                } else if block && end > high && start > low {
                    end - origin - size
                } else {
                    old
                }
            };
            let x = if frame.scroll_x {
                align(
                    target.origin.x,
                    target.max_x(),
                    port.origin.x,
                    port.size.width,
                    old.x,
                    false,
                )
            } else {
                old.x
            };
            let y = if frame.scroll_y {
                align(
                    target.origin.y,
                    target.max_y(),
                    port.origin.y,
                    port.size.height,
                    old.y,
                    true,
                )
            } else {
                old.y
            };
            let offset = crate::scroll::clamp(frame, Point { x, y });
            offsets.push((frame.owner, offset));
            moved.x += old.x - offset.x;
            moved.y += old.y - offset.y;
        }
        offsets
    }
}

#[allow(clippy::too_many_arguments)]
fn sticky_axis(
    start: f32,
    length: f32,
    min: f32,
    max: f32,
    port: f32,
    port_length: f32,
    leading: Option<f32>,
    trailing: Option<f32>,
) -> f32 {
    let mut position = start;
    if let Some(end) = trailing {
        let end = end.min(port_length - length - leading.unwrap_or(0.0));
        position = position.min(port + port_length - end - length);
    }
    if let Some(lead) = leading {
        position = position.max(port + lead);
    }
    position.clamp(min.min(start), (max - length).max(start)) - start
}

/// Whether the transform of a fragment's style applies to it.
pub(crate) fn takes_transform(fragment: &Fragment) -> bool {
    fragment.style.stacking.display != DisplayKind::Inline || fragment.kind.is_replaced()
}

/// The transform of a fragment's style, from its transform origin.
pub(crate) fn own_transform(fragment: &Fragment) -> euclid::default::Transform3D<f32> {
    use euclid::default::Transform3D;
    let size = transform_reference_box(fragment).size;
    // CSS multiplies the transform list in declaration order.
    let operations = fragment.style.properties.transform.iter().rev();
    operations.fold(Transform3D::identity(), |local, operation| {
        local.then(&Transform3D::from_arrays(operation.matrix(size)))
    })
}

pub(crate) fn transform_reference_box(fragment: &Fragment) -> Rect {
    match fragment.style.properties.transform_box {
        GeometryBox::Content | GeometryBox::Fill => inset(
            inset(fragment.border_box, fragment.border),
            fragment.padding,
        ),
        GeometryBox::Padding => inset(fragment.border_box, fragment.border),
        _ => fragment.border_box,
    }
}

pub(crate) fn reference_point(rect: Rect, position: Position2D) -> Point {
    Point {
        x: rect.origin.x + position.x.px + rect.size.width * position.x.fraction,
        y: rect.origin.y + position.y.px + rect.size.height * position.y.fraction,
    }
}

pub(crate) fn bounding(rects: impl Iterator<Item = Rect>) -> Rect {
    let is_empty = |rect: Rect| rect.size.width == 0.0 || rect.size.height == 0.0;
    let union = |a: Rect, b: Rect| {
        if is_empty(a) {
            return b;
        }
        if is_empty(b) {
            return a;
        }
        let x = a.origin.x.min(b.origin.x);
        let y = a.origin.y.min(b.origin.y);
        Rect::new(
            x,
            y,
            a.max_x().max(b.max_x()) - x,
            a.max_y().max(b.max_y()) - y,
        )
    };
    rects.reduce(union).unwrap_or_default()
}

/// Only properties that `used_value` resolves against fragments need layout.
/// A logical side maps to the same family of physical sides in every mode.
pub(crate) fn needs_used_value(property: &str) -> bool {
    use style::properties::{LonghandId, PropertyDeclarationId, PropertyId};
    let needs_box = |id: LonghandId| {
        use LonghandId::*;
        matches!(
            id.to_physical(style::logical_geometry::WritingMode::empty()),
            Width
                | Height
                | Transform
                | TransformOrigin
                | PaddingTop
                | PaddingRight
                | PaddingBottom
                | PaddingLeft
                | MarginTop
                | MarginRight
                | MarginBottom
                | MarginLeft
                | Top
                | Right
                | Bottom
                | Left
        )
    };
    let Ok(id) = PropertyId::parse_enabled_for_all_content(property) else {
        return false;
    };
    match id.as_shorthand() {
        Err(PropertyDeclarationId::Longhand(id)) => needs_box(id),
        Err(_) => false,
        Ok(shorthand) => shorthand.longhands().any(needs_box),
    }
}

/// The insets of a box beside an anchor, without those that are `auto`.
pub(crate) type UsedInsets = taffy::Rect<Option<f32>>;

pub(crate) fn computed_style(
    document: &Document,
    cascade: &vellium_style::Cascade<'_>,
    (geometry, part, anchored_insets): (
        Option<&Geometry<'_>>,
        Option<&Fragment>,
        Option<UsedInsets>,
    ),
    owner: NodeId,
    pseudo: Option<vellium_types::engine::Pseudo>,
    property: &str,
) -> String {
    use style::{
        properties::{
            Importance, LonghandId, PropertyDeclarationBlock, PropertyDeclarationId, PropertyId,
            SourcePropertyDeclaration, parse_one_declaration_into,
        },
        selector_parser::PseudoElement,
        stylesheets::{CssRuleType, Origin},
    };
    use vellium_types::engine::Pseudo;
    let pseudo_element = pseudo.map(|pseudo| match pseudo {
        Pseudo::Before => PseudoElement::Before,
        Pseudo::After => PseudoElement::After,
        Pseudo::Marker => PseudoElement::Marker,
        Pseudo::Backdrop => PseudoElement::Backdrop,
        Pseudo::Placeholder => PseudoElement::Placeholder,
        Pseudo::FirstLetter => PseudoElement::FirstLetter,
        Pseudo::FirstLine => PseudoElement::FirstLine,
        Pseudo::WebkitScrollbar => PseudoElement::WebkitScrollbar,
        Pseudo::WebkitScrollbarThumb => PseudoElement::WebkitScrollbarThumb,
        Pseudo::WebkitScrollbarTrack => PseudoElement::WebkitScrollbarTrack,
        Pseudo::WebkitScrollbarTrackPiece => PseudoElement::WebkitScrollbarTrackPiece,
        Pseudo::WebkitScrollbarCorner => PseudoElement::WebkitScrollbarCorner,
        Pseudo::WebkitScrollbarButton => PseudoElement::WebkitScrollbarButton,
    });
    let Some(css) = cascade.computed_style(document, owner, pseudo_element.as_ref()) else {
        return String::new();
    };
    let css = if pseudo.is_none() {
        let css = crate::controls::menu_style(document, owner, css);
        crate::controls::toggle_style(document, owner, css)
    } else {
        css
    };
    let Ok(id) = PropertyId::parse_enabled_for_all_content(property) else {
        return String::new();
    };
    let first = geometry.and_then(|geometry| {
        if let Some(pseudo) = pseudo {
            let kind = match pseudo {
                Pseudo::Before => Some(FragmentKind::Before),
                Pseudo::After => Some(FragmentKind::After),
                Pseudo::Marker => Some(FragmentKind::Marker),
                Pseudo::Backdrop => Some(FragmentKind::Backdrop),
                Pseudo::FirstLetter => Some(FragmentKind::FirstLetter),
                _ => None,
            };
            kind.and_then(|kind| {
                geometry.index.missing.node(owner);
                geometry
                    .tree
                    .nodes
                    .values()
                    .find(|fragment| fragment.owner == owner && fragment.kind == kind)
            })
        } else {
            geometry.boxes(owner).next().or(part)
        }
    });
    // An automatic least size means something for the items of these alone.
    let is_item = || {
        let parent = document.flat_parent(owner);
        parent
            .and_then(|parent| cascade.computed_style(document, parent, None))
            .is_some_and(|css| {
                use style::values::specified::box_::DisplayInside;
                let inside = css.get_display().inside();
                matches!(inside, DisplayInside::Flex | DisplayInside::Grid)
            })
    };
    let resolve = |longhand: LonghandId| {
        let physical = longhand.to_physical(css.writing_mode);
        let inset = anchored_insets.and_then(|insets| match physical {
            LonghandId::Top => insets.top,
            LonghandId::Right => insets.right,
            LonghandId::Bottom => insets.bottom,
            LonghandId::Left => insets.left,
            _ => None,
        });
        if let Some(inset) = inset {
            let inset = style::values::computed::CSSPixelLength::new(inset);
            return style_traits::ToCss::to_css_string(&inset);
        }
        let least = matches!(physical, LonghandId::MinWidth | LonghandId::MinHeight);
        first
            .zip(geometry)
            .and_then(|(fragment, geometry)| used_value(geometry, &css, physical, fragment))
            .unwrap_or_else(|| {
                if longhand == LonghandId::FontFamily {
                    return chromium_font_family(&css.get_font().font_family);
                }
                if let Some(value) = crate::css::without_box(&css, physical) {
                    return value;
                }
                let value = css.computed_value_to_string(PropertyDeclarationId::Longhand(longhand));
                if least && value == "auto" && !is_item() {
                    return "0px".into();
                }
                chromium_spelling(longhand, value)
            })
    };
    match id.as_shorthand() {
        Err(PropertyDeclarationId::Longhand(longhand)) => resolve(longhand),
        Err(custom) => css.computed_value_to_string(custom),
        Ok(shorthand) => {
            let mut block = PropertyDeclarationBlock::default();
            for longhand in shorthand.longhands() {
                let mut declarations = SourcePropertyDeclaration::default();
                if parse_one_declaration_into(
                    &mut declarations,
                    PropertyId::NonCustom(longhand.into()),
                    &resolve(longhand),
                    Origin::Author,
                    &cascade.resources().document_url.clone().into(),
                    None,
                    style_traits::ParsingMode::DEFAULT,
                    document.quirks(),
                    CssRuleType::Style,
                )
                .is_err()
                {
                    return String::new();
                }
                block.extend(declarations.drain(), Importance::Normal);
            }
            let mut result = String::new();
            block
                .property_value_to_css(&id, &mut result)
                .expect("writing CSS to String");
            result
        }
    }
}

/// Spells a computed value the way Chromium serializes it where Stylo's
/// spelling differs: Stylo writes the `-webkit-left`, `-webkit-center` and
/// `-webkit-right` aliases of `text-align` with its own `-moz-` prefix.
fn chromium_spelling(longhand: style::properties::LonghandId, value: String) -> String {
    if longhand != style::properties::LonghandId::TextAlign {
        return value;
    }
    match value.strip_prefix("-moz-") {
        Some(keyword @ ("left" | "center" | "right")) => format!("-webkit-{keyword}"),
        _ => value,
    }
}

/// Spells a computed `font-family` the way Chromium does. Stylo writes a
/// family name as a sequence of identifiers wherever it can, so
/// `"Times New Roman"` comes out bare. Chromium writes a name bare only when
/// it is one CSS identifier other than a CSS-wide keyword, `default` or a
/// generic family's name in any case, and quotes it otherwise. Servo builds
/// of Stylo also read a bare `math` as a family name where Chromium reads
/// the generic family; Stylo does not keep whether such a name was quoted.
fn chromium_font_family(family: &style::values::computed::font::FontFamily) -> String {
    use style::values::computed::font::{FontFamilyNameSyntax, SingleFontFamily};
    use style_traits::ToCss;
    const RESERVED: [&str; 13] = [
        "initial",
        "inherit",
        "unset",
        "revert",
        "revert-layer",
        "default",
        "serif",
        "sans-serif",
        "cursive",
        "fantasy",
        "monospace",
        "system-ui",
        "math",
    ];
    let is_identifier = |name: &str| {
        let start = |c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii();
        let mut chars = name.strip_prefix('-').unwrap_or(name).chars();
        chars.next().is_some_and(start) && chars.all(|c| start(c) || c.is_ascii_digit() || c == '-')
    };
    family
        .families
        .iter()
        .map(|single| match single {
            SingleFontFamily::FamilyName(family) => {
                let name = family.name.to_string();
                if family.syntax == FontFamilyNameSyntax::Identifiers
                    && name.eq_ignore_ascii_case("math")
                {
                    return "math".into();
                }
                let bare = is_identifier(&name)
                    && !RESERVED.iter().any(|word| name.eq_ignore_ascii_case(word));
                let mut family = family.clone();
                family.syntax = if bare {
                    FontFamilyNameSyntax::Identifiers
                } else {
                    FontFamilyNameSyntax::Quoted
                };
                family.to_css_string()
            }
            SingleFontFamily::Generic(_) => single.to_css_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn usable_padding_box(fragment: &Fragment) -> Rect {
    usable_box_inside(fragment, fragment.border)
}

fn usable_box_inside(fragment: &Fragment, border: Edges<f32>) -> Rect {
    let inside_border = inset(fragment.border_box, border);
    fragment
        .scroll
        .as_deref()
        .map_or(inside_border, |scroll| inset(inside_border, scroll.gutter))
}

/// The transform of a box as one matrix, with its numbers written by `number`.
pub(crate) fn used_transform(
    css: &style::properties::ComputedValues,
    fragment: &Fragment,
    number: impl Fn(f64) -> String,
) -> Option<String> {
    use style::values::computed::CSSPixelLength;
    let transform = css.get_transform();
    if transform.0.is_empty() {
        return Some("none".into());
    }
    let reference = transform_reference_box(fragment);
    let basis = euclid::rect(
        CSSPixelLength::new(0.0),
        CSSPixelLength::new(0.0),
        CSSPixelLength::new(reference.size.width),
        CSSPixelLength::new(reference.size.height),
    );
    let (matrix, is_3d) = transform.to_transform_3d_matrix_f64(Some(&basis)).ok()?;
    let (function, values): (_, &[f64]) = if is_3d {
        ("matrix3d", &matrix.to_array())
    } else {
        (
            "matrix",
            &[
                matrix.m11, matrix.m12, matrix.m21, matrix.m22, matrix.m41, matrix.m42,
            ],
        )
    };
    // What is left of the sine or cosine of a right angle is 0 in Chromium.
    let largest = values.iter().fold(0.0_f64, |most, n| most.max(n.abs()));
    let least = (largest * 1e-15).min(1e-9);
    let values = values
        .iter()
        .map(|&n| {
            if n.abs() <= least {
                "0".into()
            } else {
                number(n)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("{function}({values})"))
}

/// A number as C's `%.6g` writes it, which Chromium uses in a matrix.
fn six_digits(number: f64) -> String {
    if !number.is_finite() {
        return number.to_string().replace("inf", "infinity");
    }
    let digits = format!("{number:.5e}");
    let (mantissa, exponent) = digits.split_once('e').expect("an exponent");
    let trim = |digits: &str| -> String {
        let digits = digits.trim_end_matches('0');
        digits.trim_end_matches('.').into()
    };
    let exponent: i32 = exponent.parse().expect("a whole exponent");
    match usize::try_from(5 - exponent) {
        Ok(0) => format!("{number:.0}"),
        Ok(decimals) if exponent >= -4 => trim(&format!("{number:.decimals$}")),
        _ => {
            let sign = if exponent < 0 { '-' } else { '+' };
            format!("{}e{sign}{:02}", trim(mantissa), exponent.abs())
        }
    }
}

fn used_value(
    geometry: &Geometry<'_>,
    css: &style::properties::ComputedValues,
    property: style::properties::LonghandId,
    fragment: &Fragment,
) -> Option<String> {
    use crate::css::stylo::{BoxSizing as CssBoxSizing, Position as CssPosition};
    use style::{properties::LonghandId::*, values::computed::CSSPixelLength};
    use style_traits::ToCss;
    let box_rect = geometry.tree.resolve(fragment.id, fragment.border_box);
    // A relative inline box contains only the absolute boxes in it.
    let absolute = css.get_box().position == CssPosition::Absolute;
    let containing = fragment
        .containing_block
        .and_then(|id| geometry.tree.nodes.get(&id))
        .filter(|containing| absolute || !is_inline_slice(containing))
        .or_else(|| {
            geometry.ancestors(fragment).find(|f| {
                matches!(f.kind, FragmentKind::Box | FragmentKind::Viewport)
                    && (absolute || !is_inline_slice(f))
            })
        })?;
    let (padding_box, content_box) = if is_inline_slice(containing) {
        let area = geometry.inline_area(containing);
        (area, area)
    } else {
        let padding_box = geometry
            .tree
            .resolve(containing.id, usable_padding_box(containing));
        (padding_box, inset(padding_box, containing.padding))
    };
    let content_width = CSSPixelLength::new(content_box.size.width);
    // Only what a percentage gives is rounded as layout does.
    let used = |length: &crate::css::stylo::LengthPercentage, basis| match length.to_length() {
        Some(length) => length.px(),
        None => taffy::in_64ths(length.resolve(basis).px()),
    };
    let value = match property {
        Transform => {
            return used_transform(css, fragment, six_digits);
        }
        TransformOrigin => {
            let props = &fragment.style.properties;
            let rect = transform_reference_box(fragment);
            let point = reference_point(
                Rect {
                    origin: Point::default(),
                    ..rect
                },
                props.transform_origin,
            );
            let mut result = format!("{}px {}px", point.x, point.y);
            if props.transform_origin_z != 0.0 {
                use std::fmt::Write;
                write!(result, " {}px", props.transform_origin_z).expect("writing CSS to String");
            }
            return Some(result);
        }
        Width | Height
            if fragment.style.stacking.display != DisplayKind::Inline
                || fragment.kind.is_replaced() =>
        {
            let size = if *css.get_box_sizing() == CssBoxSizing::BorderBox {
                box_rect.size
            } else {
                inset(usable_padding_box(fragment), fragment.padding).size
            };
            if property == Width {
                size.width
            } else {
                size.height
            }
        }
        PaddingTop => used(&css.get_padding().padding_top.0, content_width),
        PaddingRight => used(&css.get_padding().padding_right.0, content_width),
        PaddingBottom => used(&css.get_padding().padding_bottom.0, content_width),
        PaddingLeft => used(&css.get_padding().padding_left.0, content_width),
        MarginTop | MarginRight | MarginBottom | MarginLeft => {
            let (margin, own) = (css.get_margin(), fragment.margin);
            let (side, own) = match property {
                MarginTop => (&margin.margin_top, own.top),
                MarginRight => (&margin.margin_right, own.right),
                MarginBottom => (&margin.margin_bottom, own.bottom),
                _ => (&margin.margin_left, own.left),
            };
            match side {
                crate::css::stylo::MarginVal::LengthPercentage(length)
                    if is_inline_slice(fragment) || length.to_length().is_some() =>
                {
                    used(length, content_width)
                }
                _ if !is_inline_slice(fragment) => own,
                crate::css::stylo::MarginVal::Auto => 0.0,
                _ => return None,
            }
        }
        Top | Right | Bottom | Left
            if matches!(
                css.get_box().position,
                CssPosition::Absolute | CssPosition::Fixed
            ) =>
        {
            let margin = fragment.margin;
            match property {
                Top => box_rect.origin.y - padding_box.origin.y - margin.top,
                Right => padding_box.max_x() - box_rect.max_x() - margin.right,
                Bottom => padding_box.max_y() - box_rect.max_y() - margin.bottom,
                _ => box_rect.origin.x - padding_box.origin.x - margin.left,
            }
        }
        Top | Right | Bottom | Left if css.get_box().position == CssPosition::Relative => {
            let position = css.get_position();
            let (side, opposite, basis) = match property {
                Top => (&position.top, &position.bottom, content_box.size.height),
                Right => (&position.right, &position.left, content_box.size.width),
                Bottom => (&position.bottom, &position.top, content_box.size.height),
                _ => (&position.left, &position.right, content_box.size.width),
            };
            let basis = CSSPixelLength::new(basis);
            match (length_of_inset(side), length_of_inset(opposite)) {
                (Some(length), _) => used(&length, basis),
                (_, Some(length)) => -used(&length, basis),
                _ => 0.0,
            }
        }
        _ => return None,
    };
    // Six significant digits, as Chromium and Stylo write CSS numbers.
    Some(CSSPixelLength::new(if value == 0.0 { 0.0 } else { value }).to_css_string())
}
