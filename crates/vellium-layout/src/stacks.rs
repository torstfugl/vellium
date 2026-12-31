// SPDX-License-Identifier: MIT
//! Long block stacks lay their children out in segment boxes: anonymous
//! blocks of 8 to 32 boxes, about 20 on average, grouped again until one
//! level fits in the stack. A change inside one child then lays out one path
//! of segments and not every sibling.
//!
//! A segment has no margin, padding or border, so margins collapse through
//! it as they do between the children. A stack where that could place a
//! box differently stays flat, and the reason is counted. Floats reach into
//! the segments after them as they reach into any block.

use taffy::{BlockContext, LayoutInput, LayoutOutput, Rect, ResolveOrZero};
use vellium_types::fragment::FragmentKind;

use crate::{
    Id,
    limits::Limits,
    markers::has_number,
    reach::{FlowEnd, scrolls},
    splice,
    tree::{BoxTree, Content},
};
use rustc_hash::{FxHashMap, FxHashSet};

/// A segment ends after at least `MIN` items where the next item's key
/// picks it, one time in `SPREAD`, and after `MAX` items otherwise.
const MIN: usize = 8;
const SPREAD: u64 = 16;
const MAX: usize = 32;
/// A stack gets segments from this many children. One count for both ways
/// keeps an update's segments those of a fresh layout.
const ENTER: usize = 128;

/// The segments that Taffy lays out in place of a stack's children.
#[derive(Debug)]
pub(crate) struct Stack {
    pub top: Vec<Id>,
    /// Whether an item's marker may count the items before it.
    pub numbered: bool,
    /// Whether an item may have floats that others are beside.
    pub floats: bool,
}

/// A box that gained or lost children, and the segments of a stack they were
/// put in or taken from. Those still list the right items, however many.
#[derive(Debug)]
pub(crate) struct Spliced {
    pub parent: Id,
    pub segments: Vec<Id>,
}

/// Why a stack fell back to a flat layout while being laid out, kept while
/// it has the same children so that edits do not group it again each time.
#[derive(Debug)]
pub(crate) struct Held {
    pub reason: StackFallback,
    pub children: Vec<Id>,
}

/// What a segment knows of its items after its last layout, in its own space.
/// A scroll container adds each child to its overflow apart: these are the
/// edges it would add for the items, as Taffy has them.
#[derive(Debug)]
pub(crate) struct Segment {
    /// The furthest left, right and bottom edges of the items' overflow.
    pub far: Rect<f32>,
    /// The nearest of the same edges. An item wholly before the start of a
    /// scroll container adds nothing.
    pub near: Rect<f32>,
    /// The furthest edges of the items' margin boxes, before they move as
    /// relative ones. A scroll container pads past these.
    pub margins: Rect<f32>,
    /// The first item's margins collapse through it.
    leading: bool,
    /// A segment inside starts with such an item.
    inner: bool,
    /// Negative margins move the end of the items above the start, where no
    /// height reaches.
    negative: bool,
    /// Bounds around what the items paint, once they are known, or that the
    /// fragments of the items cannot wait.
    pub ink: Option<Option<vellium_types::Rect>>,
}

impl Default for Segment {
    fn default() -> Self {
        let far = Rect {
            left: f32::INFINITY,
            right: f32::NEG_INFINITY,
            top: 0.0,
            bottom: f32::NEG_INFINITY,
        };
        Self {
            far,
            near: Rect {
                left: f32::NEG_INFINITY,
                right: f32::INFINITY,
                top: 0.0,
                bottom: f32::INFINITY,
            },
            margins: far,
            leading: false,
            inner: false,
            negative: false,
            ink: None,
        }
    }
}

impl Segment {
    /// Adds an item's overflow edges, `at` an offset.
    fn add(&mut self, at: taffy::Point<f32>, far: Rect<f32>, near: Rect<f32>) {
        let (x, y) = (at.x, at.y);
        self.far.left = self.far.left.min(x + far.left);
        self.far.right = self.far.right.max(x + far.right);
        self.far.bottom = self.far.bottom.max(y + far.bottom);
        self.near.left = self.near.left.max(x + near.left);
        self.near.right = self.near.right.min(x + near.right);
        self.near.bottom = self.near.bottom.min(y + near.bottom);
    }
}

/// What of a box's subtree reaches the formatting context around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Escapes {
    sticky: bool,
    /// An absolute box placed at its static block position.
    absolute: bool,
    /// A fixed box placed at its static block position.
    fixed: bool,
    /// An absolute or fixed box that a box around this one places. Its
    /// position in a segment's space would move with the segment.
    placed_absolute: bool,
    placed_fixed: bool,
    /// A box that the viewport places, whatever is around it.
    top_layer: bool,
    /// The height around the box can decide its height or place, or those of
    /// a box on one of its lines.
    pub percent: bool,
    /// A float that boxes after this one can be beside.
    pub floats: bool,
    /// It is a float or has one in it, at any depth.
    pub floating: bool,
    /// Margins surely do not collapse through the box, as far as its style
    /// and boxes tell. A segment never starts with a box that is not.
    solid: bool,
}

impl Escapes {
    /// Whether this is a float, or a box with floats and maybe nothing else.
    fn only_floats(&self) -> bool {
        self.floats && !self.solid
    }
}

/// Why a stack is laid out without segments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackFallback {
    FewChildren,
    NotBlock,
    WritingMode,
    PercentUnderDefinite,
    ChildPosition,
    SubtreeSticky,
    SubtreeStaticPosition,
    SubtreeOutOfFlow,
    ExcludedKind,
    CollapseCase,
    UnreachableChild,
}

impl StackFallback {
    pub const ALL: [Self; 11] = [
        Self::FewChildren,
        Self::NotBlock,
        Self::WritingMode,
        Self::PercentUnderDefinite,
        Self::ChildPosition,
        Self::SubtreeSticky,
        Self::SubtreeStaticPosition,
        Self::SubtreeOutOfFlow,
        Self::ExcludedKind,
        Self::CollapseCase,
        Self::UnreachableChild,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::FewChildren => "few_children",
            Self::NotBlock => "not_block",
            Self::WritingMode => "writing_mode",
            Self::PercentUnderDefinite => "percent_under_definite",
            Self::ChildPosition => "child_position",
            Self::SubtreeSticky => "subtree_sticky",
            Self::SubtreeStaticPosition => "subtree_static_position",
            Self::SubtreeOutOfFlow => "subtree_out_of_flow",
            Self::ExcludedKind => "excluded_kind",
            Self::CollapseCase => "collapse_case",
            Self::UnreachableChild => "unreachable_child",
        }
    }
}

impl BoxTree<'_> {
    /// Whether `id` is a segment, whose fragment is a group.
    pub fn is_segment(&self, id: Id) -> bool {
        matches!(self[id].content, Content::Segment(_))
    }

    /// Lays out a stack's segments, or its children when the context could
    /// place them differently.
    pub fn compute_stack(
        &mut self,
        id: Id,
        input: LayoutInput,
        mut block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let Some(stack) = &self[id].stack else {
            return taffy::compute_block_layout(self, id, input, block);
        };
        let full = input.run_mode == taffy::RunMode::PerformLayout;
        let top = stack.top.clone();
        let clamp = self.clamp;
        let mut output = taffy::compute_block_layout(self, id, input, block.as_deref_mut());
        if !full || block.as_ref().is_some_and(|block| block.missed_floats()) {
            return output;
        }
        // A collapsed-through box at a segment's start sits where the margins
        // after it end, not where the flat stack puts it. What follows items
        // that end above their segment's start would not move up as far.
        let differs = top.iter().any(|&segment| {
            let Content::Segment(data) = &self[segment].content else {
                unreachable!("a stack holds segments")
            };
            data.leading || data.inner || data.negative
        });
        let reason = if differs {
            Some(StackFallback::CollapseCase)
        } else {
            (!self.reaches_all(id, input, &top, &output)).then_some(StackFallback::UnreachableChild)
        };
        if let Some(reason) = reason {
            self.flatten(id, reason);
            let children = self[id].children.clone();
            self[id].held = Some(Box::new(Held { reason, children }));
            self[id].cache.clear();
            if let Some(block) = &mut block {
                block.restart();
            }
            self.clamp = clamp;
            return taffy::compute_block_layout(self, id, input, block);
        }
        if !scrolls(&self[id].style) {
            // Taffy counts the height of the segments, which a last item with
            // no height or that moved up does not fill.
            let border = self[id]
                .style
                .border
                .resolve_or_zero(input.parent_size.width, |handle, basis| {
                    self.calcs.resolve(handle, basis)
                });
            let ends = top.iter().filter_map(|&segment| {
                let far = overflow_contribution(&self[segment])?;
                Some(self[segment].layout.location.y - border.top + far.bottom)
            });
            let overflow = output.scrollable_overflow_rect;
            output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
                Rect {
                    bottom: ends.fold(0.0, f32::max),
                    ..overflow.rect()
                },
                overflow.is_reversed(),
            );
        }
        output
    }

    /// Lays out a segment, then notes the edges its stack needs.
    pub fn compute_segment(
        &mut self,
        id: Id,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let output = taffy::compute_block_layout(self, id, input, block);
        if input.run_mode != taffy::RunMode::PerformLayout {
            return output;
        }
        let mut data = Segment::default();
        let mut end = FlowEnd::new(0.0);
        let mut at_start = true;
        for (index, &item) in self[id].children.iter().enumerate() {
            let node = &self[item];
            let location = node.layout.location;
            data.margins = data.margins.union(self.margin_box(item, id, &mut end));
            if let Content::Segment(inner) = &node.content {
                data.add(location, inner.far, inner.near);
                data.inner |= inner.inner || index > 0 && inner.leading;
                data.negative |= inner.negative;
                if index == 0 {
                    data.leading = inner.leading;
                }
                continue;
            }
            if at_start {
                // Floats are where the margins before the segment put them.
                at_start = node.escapes.only_floats()
                    && (node.style.float.is_floated() || collapses_through(node));
                data.leading = !at_start && collapses_through(node);
            }
            if let Some(far) = overflow_contribution(node) {
                data.add(location, far, far);
            }
        }
        data.negative |= end.edge < 0.0;
        self[id].content = Content::Segment(Box::new(data));
        output
    }

    /// Whether a scroll container can reach all its items. Those out of reach
    /// add nothing to what it scrolls, and a segment adds up all it has.
    fn reaches_all(&self, id: Id, input: LayoutInput, top: &[Id], output: &LayoutOutput) -> bool {
        let style = &self[id].style;
        if !scrolls(style) {
            return true;
        }
        let basis = input.parent_size.width;
        let calc = |handle, basis| self.calcs.resolve(handle, basis);
        let padding = style.padding.resolve_or_zero(basis, calc);
        let border = style.border.resolve_or_zero(basis, calc);
        let mut data = Segment::default();
        for &segment in top {
            let Content::Segment(inner) = &self[segment].content else {
                continue;
            };
            // Segments sit at the content edge, where Taffy measures from the
            // padding edge.
            let at = taffy::Point {
                x: padding.left,
                y: self[segment].layout.location.y - border.top,
            };
            data.add(at, inner.far, inner.near);
        }
        // The width Taffy checks a child's start against.
        let width = self[top[0]].layout.size.width + padding.left + padding.right;
        let in_reach = if output.scrollable_overflow_rect.is_reversed().x {
            data.near.left < width
        } else {
            data.near.right > 0.0
        };
        in_reach && data.near.bottom > 0.0
    }

    /// Lays a stack's children out flat again.
    fn flatten(&mut self, id: Id, reason: StackFallback) {
        let rare = self[id].rare.as_mut();
        let Some(stack) = rare.and_then(|rare| rare.stack.take()) else {
            return;
        };
        self.counts.stacks_rejected[reason as usize] += 1;
        self.remove_segments(id, stack.top);
        for index in 0..self[id].children.len() {
            let child = self[id].children[index];
            self[child].segment = None;
        }
    }

    /// Removes the segments of `stack` and those inside them.
    pub fn remove_segments(&mut self, stack: Id, mut pending: Vec<Id>) {
        while let Some(segment) = pending.pop() {
            let node = self.drop_segment(segment);
            pending.extend(
                node.children
                    .into_iter()
                    .filter(|&item| self.is_own_segment(stack, item)),
            );
        }
    }

    /// Removes a segment, whose group fragment the next emission retires.
    fn drop_segment(&mut self, segment: Id) -> Box<crate::tree::BoxNode> {
        let node = self.boxes.remove(segment);
        self.boxes.dropped.extend(node.emission.fragment);
        node
    }

    /// Whether `item` is one of `stack`'s segments. A removed item's slot may
    /// hold a box of another stack by now.
    fn is_own_segment(&self, stack: Id, item: Id) -> bool {
        self.boxes.get(item).is_some_and(|node| {
            node.parent == Some(stack) && matches!(node.content, Content::Segment(_))
        })
    }

    /// Gives the boxes built in this update, and the stacks around them, the
    /// segments they should have. `rebuilt` are those that replaced a box,
    /// whose escapes still are the old box's.
    pub fn update_stacks(
        &mut self,
        fresh: &[Id],
        rebuilt: &[Id],
        spliced: Vec<Spliced>,
        enabled: bool,
    ) {
        let before: Vec<_> = rebuilt
            .iter()
            .filter(|&&id| self.boxes.get(id).is_some())
            .map(|&id| (id, self[id].escapes))
            .collect();
        // Children come after their parents in `fresh`.
        for &id in fresh.iter().rev() {
            self[id].escapes = escapes(self, id);
        }
        let new: FxHashSet<Id> = fresh.iter().copied().collect();
        let lists: Vec<_> = spliced
            .iter()
            .map(|splice| splice.parent)
            .filter(|&id| self[id].stack.is_none())
            .collect();
        // The other steps read the segments, so they come once all are cut.
        let flattened: Vec<_> = spliced
            .into_iter()
            .filter_map(|splice| self.finish_splice(splice))
            .collect();
        for (id, old) in before.into_iter().chain(flattened) {
            self.recheck(id, old, &new, enabled);
        }
        for &id in fresh.iter().chain(&lists) {
            self.update_stack(id, &new, enabled);
        }
    }

    /// Updates the stacks around a box restyled in place, as far up as what
    /// escapes the boxes changed.
    fn recheck(&mut self, mut id: Id, mut old: Escapes, fresh: &FxHashSet<Id>, enabled: bool) {
        self.draw_items_apart(id, old);
        while let Some(parent) = self[id].parent {
            let new = self[id].escapes;
            if !fresh.contains(&parent) {
                let counts = has_number(&self[id]);
                if let Some(stack) = &mut self[parent].stack {
                    stack.numbered |= counts;
                    stack.floats |= new.floats;
                    if let Some(reason) = child_fallback(self, id) {
                        self.flatten(parent, reason);
                        self.boxes.invalidate(parent);
                        self.boxes.mark_stale(parent);
                    } else if new.solid != old.solid {
                        self.update_stack(parent, fresh, enabled);
                        self.boxes.invalidate(parent);
                        self.boxes.mark_stale(parent);
                    }
                } else if self[parent].children.len() >= ENTER {
                    // A fresh layout would look at the stack again.
                    self.update_stack(parent, fresh, enabled);
                    if self[parent].stack.is_some() {
                        self.boxes.invalidate(parent);
                        self.boxes.mark_stale(parent);
                    }
                }
            }
            if new == old {
                return;
            }
            old = self[parent].escapes;
            self[parent].escapes = escapes(self, parent);
            self.draw_items_apart(parent, old);
            id = parent;
        }
    }

    /// Draws the items of a flex or grid box again if it got its first float
    /// or lost its last one, since each is then drawn in one go or no longer.
    fn draw_items_apart(&mut self, id: Id, old: Escapes) {
        use taffy::Display;
        let node = &self[id];
        if node.escapes.floating != old.floating
            && matches!(node.style.display, Display::Flex | Display::Grid)
        {
            for index in 0..node.children.len() {
                let item = self[id].children[index];
                self.boxes.mark_stale(item);
            }
        }
    }

    fn update_stack(&mut self, id: Id, fresh: &FxHashSet<Id>, enabled: bool) {
        let node = &self[id];
        let stacked = node.stack.is_some();
        if !matches!(node.content, Content::Container) {
            if stacked {
                self.flatten(id, StackFallback::NotBlock);
            }
            return;
        }
        let items = self.split_children(id).1.len();
        if items < ENTER || !enabled {
            if stacked {
                self.flatten(id, StackFallback::FewChildren);
            }
            return;
        }
        if let Some(held) = &node.held {
            if held.children == node.children {
                self.counts.stacks_rejected[held.reason as usize] += 1;
                return;
            }
            self[id].held = None;
        }
        let reason = stack_fallback(self, id)
            .or_else(|| {
                // Every segment but the stack's first starts with a solid box.
                (!self.starts_solid(id)).then_some(StackFallback::CollapseCase)
            })
            .or_else(|| {
                let mut items = self.split_children(id).1.iter();
                items.find_map(|&child| child_fallback(self, child))
            });
        if let Some(reason) = reason {
            if stacked {
                self.flatten(id, reason);
            } else {
                self.counts.stacks_rejected[reason as usize] += 1;
            }
            return;
        }
        self.counts.stacks_segmented += 1;
        self.group(id, fresh);
    }

    /// Groups a stack's children into segments. Where a segment ends depends
    /// only on the items, so that an update gives the segments a fresh
    /// layout would, and an old segment with the same items keeps its layout.
    fn group(&mut self, id: Id, fresh: &FxHashSet<Id>) {
        let style = segment_style(&self[id].style);
        // The old segments at every level, by their first item.
        let mut old = FxHashMap::default();
        let mut pending = self[id]
            .stack
            .take()
            .map_or_else(Vec::new, |stack| stack.top);
        while let Some(segment) = pending.pop() {
            let children = &self[segment].children;
            old.insert(children[0], segment);
            pending.extend(
                children
                    .iter()
                    .copied()
                    .filter(|&item| self.is_own_segment(id, item)),
            );
        }
        // Segments built here may take the slots of removed items.
        let mut built = FxHashSet::default();
        let mut items = self.split_children(id).1.to_vec();
        let numbered = items
            .iter()
            .any(|&item| splice::holds_number(&self.boxes, item));
        let mut level = 0;
        while level == 0 || items.len() > MAX {
            let mut segments = Vec::with_capacity(items.len() / MIN + 1);
            for run in self.cut(&items, level) {
                let kept = old.get(&run[0]).copied().filter(|&segment| {
                    let node = &self[segment];
                    node.children == run
                        && *node.style == style
                        && !run
                            .iter()
                            .any(|item| fresh.contains(item) || built.contains(item))
                });
                let segment = match kept {
                    Some(segment) => {
                        old.remove(&run[0]);
                        self.keep_segment(segment, &run);
                        segment
                    }
                    None => {
                        let segment = self.add_segment(id, run, &style);
                        built.insert(segment);
                        segment
                    }
                };
                segments.push(segment);
            }
            items = segments;
            level += 1;
        }
        for &segment in &items {
            self[segment].segment = None;
        }
        for segment in old.into_values() {
            self.drop_segment(segment);
        }
        let floats = self[id]
            .children
            .iter()
            .any(|&item| self[item].escapes.floats);
        self[id].stack = Some(Box::new(Stack {
            top: items,
            numbered,
            floats,
        }));
    }

    /// Makes a segment of `stack` around items.
    fn add_segment(&mut self, stack: Id, items: Vec<Id>, style: &taffy::Style<style::Atom>) -> Id {
        self.counts.segments_built += 1;
        self.boxes.has_segments = true;
        let segment = self.add(
            self[stack].owner,
            FragmentKind::Box,
            None,
            style.clone(),
            Content::Segment(Box::default()),
        );
        for &item in &items {
            self[item].segment = Some(segment);
        }
        let node = &mut self[segment];
        node.fresh = false;
        node.parent = Some(stack);
        node.children = items;
        segment
    }

    /// Whether the first item after floats at the start of a stack is solid.
    fn starts_solid(&self, stack: Id) -> bool {
        let mut items = (self.split_children(stack).1.iter()).map(|&item| &self[item].escapes);
        items
            .find(|item| !item.only_floats())
            .is_some_and(|item| item.solid)
    }

    /// The segment that holds a stack's first items.
    pub fn first_leaf(&self, stack: Id) -> Id {
        let mut segment = self[stack].stack.as_ref().expect("a stack").top[0];
        while let Some(&first) = self[segment].children.first()
            && self.is_segment(first)
        {
            segment = first;
        }
        segment
    }

    /// Cuts a spliced stack's segments again where that is needed, or lays it
    /// out flat for what it holds now. Returns a flat stack with what escaped
    /// it before.
    fn finish_splice(&mut self, splice: Spliced) -> Option<(Id, Escapes)> {
        let Spliced {
            parent: stack,
            segments,
        } = splice;
        let node = &self[stack];
        if node.stack.is_none() {
            let old = node.escapes;
            self[stack].escapes = escapes(self, stack);
            return Some((stack, old));
        }
        let reason = if node.children.len() < ENTER {
            Some(StackFallback::FewChildren)
        } else if !self.starts_solid(stack) {
            Some(StackFallback::CollapseCase)
        } else {
            segments
                .iter()
                .flat_map(|&segment| &self[segment].children)
                .find_map(|&item| child_fallback(self, item))
        };
        let Some(reason) = reason else {
            let mut items = segments.iter().flat_map(|&segment| &self[segment].children);
            let old = self[stack].escapes;
            // Nothing else can escape the items of a stack with segments.
            let changed = old.floating || items.any(|&item| self[item].escapes.floating);
            if changed {
                let new = escapes(self, stack);
                self[stack].escapes = new;
                let mut items = self[stack].children.iter();
                let floats = items.any(|&item| self[item].escapes.floats);
                if let Some(stack) = &mut self[stack].stack {
                    stack.floats = floats;
                }
            }
            self.counts.stacks_segmented += 1;
            self.cut_again(stack, segments);
            return changed.then_some((stack, old));
        };
        self.flatten(stack, reason);
        let old = self[stack].escapes;
        self[stack].escapes = escapes(self, stack);
        Some((stack, old))
    }

    /// Gives a stack the segments `group` would, where only the items of
    /// `changed` differ. On each level the cuts of a fresh layout fall in with
    /// the old ones again soon after a change.
    fn cut_again(&mut self, stack: Id, mut changed: Vec<Id>) {
        let style = segment_style(&self[stack].style);
        let mut level = 0;
        while !changed.is_empty() {
            let mut above = Vec::new();
            let mut pending: FxHashSet<Id> = changed.iter().copied().collect();
            for segment in changed {
                if pending.contains(&segment) {
                    self.cut_from(stack, segment, level, &style, &mut pending, &mut above);
                }
            }
            changed = above;
            level += 1;
        }
        // The top is the lowest level of segments that has few enough.
        let mut top = std::mem::take(self.top(stack));
        loop {
            let below: Vec<Id> = top
                .iter()
                .flat_map(|&segment| &self[segment].children)
                .copied()
                .take(MAX + 1)
                .collect();
            if below.len() > MAX || !self.is_segment(below[0]) {
                break;
            }
            for segment in top {
                self.drop_segment(segment);
            }
            for &segment in &below {
                self[segment].segment = None;
            }
            top = below;
        }
        while top.len() > MAX {
            top = self
                .cut(&top, level)
                .into_iter()
                .map(|run| self.add_segment(stack, run, &style))
                .collect();
            level += 1;
        }
        *self.top(stack) = top;
    }

    fn top(&mut self, stack: Id) -> &mut Vec<Id> {
        &mut self[stack].stack.as_mut().expect("a stack").top
    }

    /// The list that holds the segments with `around` around them, if any.
    fn level_list(&mut self, stack: Id, around: Option<Id>) -> &mut Vec<Id> {
        match around {
            Some(around) => &mut self[around].children,
            None => self.top(stack),
        }
    }

    /// Cuts the items at and after a changed segment again, up to the first
    /// segment that did not change and starts at a cut as before. `pending`
    /// loses the changed segments met, and `above` gets the segments around
    /// the replaced ones.
    fn cut_from(
        &mut self,
        stack: Id,
        changed: Id,
        level: u64,
        style: &taffy::Style<style::Atom>,
        pending: &mut FxHashSet<Id>,
        above: &mut Vec<Id>,
    ) {
        // Whether a cut stays before a segment depends on its first item, so
        // begin with one that did not change.
        let mut first = changed;
        while pending.contains(&first)
            && let Some(before) = self.boxes.beside(first, false)
        {
            first = before;
        }
        let kept = (!pending.contains(&first)).then_some(first);
        let mut old = Vec::new();
        let mut runs = Vec::new();
        let mut run = Vec::new();
        let mut next = Some(first);
        while let Some(segment) = next {
            if !pending.remove(&segment)
                && Some(segment) != kept
                && (run.is_empty() || self.ends_before(self[segment].children[0], run.len(), level))
            {
                break;
            }
            for index in 0..self[segment].children.len() {
                let item = self[segment].children[index];
                if !run.is_empty() && self.ends_before(item, run.len(), level) {
                    runs.push(std::mem::take(&mut run));
                }
                run.push(item);
            }
            old.push(segment);
            next = self.boxes.beside(segment, true);
        }
        if !run.is_empty() {
            runs.push(run);
        }
        if kept.is_some_and(|kept| runs[0] == self[kept].children) {
            old.remove(0);
            runs.remove(0);
        }
        // The new segments go where the first old one was.
        let place = self[old[0]].segment;
        let at = splice::position(self.level_list(stack, place), old[0]);
        for segment in old {
            let around = self[segment].segment;
            self.level_list(stack, around).retain(|&id| id != segment);
            above.extend(around);
            self.drop_segment(segment);
        }
        let mut segments = Vec::with_capacity(runs.len());
        for run in runs {
            let segment = self.add_segment(stack, run, style);
            self[segment].segment = place;
            segments.push(segment);
        }
        self.level_list(stack, place).splice(at..at, segments);
    }

    /// Puts items back into the segment they were in. What was built again
    /// inside them since then was noted on the stack and not on the segment.
    fn keep_segment(&mut self, segment: Id, items: &[Id]) {
        for &item in items {
            self[item].segment = Some(segment);
            if !self[item].emission.touched {
                continue;
            }
            let emission = &mut self[segment].emission;
            emission.touched = true;
            if !emission.below.contains(&item) {
                emission.below.push(item);
            }
        }
    }

    /// Splits all items of a level into the runs its segments hold.
    fn cut(&self, items: &[Id], level: u64) -> Vec<Vec<Id>> {
        let mut runs = Vec::with_capacity(items.len() / MIN + 1);
        let mut start = 0;
        for end in 1..=items.len() {
            if end == items.len() || self.ends_before(items[end], end - start, level) {
                runs.push(items[start..end].to_vec());
                start = end;
            }
        }
        runs
    }

    /// Whether a segment at `level` that has `run` items ends before `item`.
    fn ends_before(&self, item: Id, run: usize, level: u64) -> bool {
        let mut first = item;
        while self.is_segment(first) {
            first = self[first].children[0];
        }
        let node = &self[first];
        let picked = || {
            // SplitMix64, so that nearby node ids spread.
            let mut key = u64::from(node.owner.raw()) ^ level.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            key = (key ^ (key >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            key = (key ^ (key >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (key ^ (key >> 31)).is_multiple_of(SPREAD)
        };
        node.escapes.solid && (run >= MAX || run >= MIN && picked())
    }
}

/// A segment lays its items out as the stack would: in its direction, and
/// with its legacy and `justify-items` alignment. It stretches across the
/// stack whatever `justify-items` says.
fn segment_style(stack: &taffy::Style<style::Atom>) -> taffy::Style<style::Atom> {
    taffy::Style {
        display: taffy::Display::Block,
        direction: stack.direction,
        text_align: stack.text_align,
        justify_items: stack.justify_items,
        justify_self: Some(taffy::AlignSelf::STRETCH),
        ..Default::default()
    }
}

pub(crate) fn collapses_through(node: &crate::tree::BoxNode) -> bool {
    node.cache
        .full
        .as_ref()
        .is_some_and(|full| full.output.margins_can_collapse_through)
}

/// The edges a box adds to its scroll container's overflow, from its
/// border box origin, as Taffy has them. A box with no extent adds none.
pub(crate) fn overflow_contribution(node: &crate::tree::BoxNode) -> Option<Rect<f32>> {
    let mut area = contribution(node, node.layout.scrollable_overflow_rect.rect());
    if let Content::Segment(segment) = &node.content {
        // Its own height is not that of a box.
        area.bottom = segment.far.bottom;
    }
    (area.right > 0.0 && area.bottom > 0.0).then_some(area)
}

/// The border box of a box with what of `inner`, its own overflow, it lets out.
pub(crate) fn contribution(node: &crate::tree::BoxNode, inner: Rect<f32>) -> Rect<f32> {
    let layout = &node.layout;
    let style = &node.style;
    let overflow = style.overflow;
    let scroll = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
    let propagates = |axis: taffy::Overflow| {
        !scroll && !style.contain.contains_scrollable_overflow() && axis == taffy::Overflow::Visible
    };
    let mut area = Rect {
        left: 0.0,
        right: layout.size.width,
        top: 0.0,
        bottom: layout.size.height,
    };
    if propagates(overflow.x) {
        area.left = area.left.min(inner.left + layout.border.left);
        area.right = area.right.max(inner.right + layout.border.left);
    }
    if propagates(overflow.y) {
        area.top = area.top.min(inner.top + layout.border.top);
        area.bottom = area.bottom.max(inner.bottom + layout.border.top);
    }
    area
}

/// Why a box cannot have segments, whatever its children.
fn stack_fallback(tree: &BoxTree<'_>, id: Id) -> Option<StackFallback> {
    let node = &tree[id];
    let Some(css) = &node.css else {
        return Some(StackFallback::ExcludedKind);
    };
    let in_table_or_root = node.parent.is_none_or(|parent| {
        tree[parent].content.holds_cells() || tree[parent].kind == FragmentKind::Viewport
    });
    if node.kind != FragmentKind::Box || node.anonymous || in_table_or_root {
        return Some(StackFallback::ExcludedKind);
    }
    if !matches!(
        node.style.display,
        taffy::Display::Block | taffy::Display::FlowRoot
    ) {
        return Some(StackFallback::NotBlock);
    }
    if css.writing_mode.is_vertical() {
        return Some(StackFallback::WritingMode);
    }
    None
}

/// Why a child cannot sit in a segment.
fn child_fallback(tree: &BoxTree<'_>, id: Id) -> Option<StackFallback> {
    let node = &tree[id];
    if !matches!(
        node.style.position,
        taffy::Position::Static | taffy::Position::Relative
    ) {
        return Some(StackFallback::ChildPosition);
    }
    let escapes = node.escapes;
    // A segment's height is not definite, so these would resolve against
    // nothing where the stack's height can be definite.
    if escapes.percent {
        return Some(StackFallback::PercentUnderDefinite);
    }
    if escapes.sticky {
        return Some(StackFallback::SubtreeSticky);
    }
    if escapes.absolute || escapes.fixed {
        return Some(StackFallback::SubtreeStaticPosition);
    }
    if escapes.placed_absolute || escapes.placed_fixed || escapes.top_layer {
        return Some(StackFallback::SubtreeOutOfFlow);
    }
    None
}

/// What of a box's subtree reaches the box around it, from its own style and
/// its children's escapes.
pub(crate) fn escapes(tree: &BoxTree<'_>, id: Id) -> Escapes {
    let node = &tree[id];
    let style = &node.style;
    let mut inner = Escapes::default();
    for &child in &node.children {
        let child = tree[child].escapes;
        inner.sticky |= child.sticky;
        inner.absolute |= child.absolute;
        inner.fixed |= child.fixed;
        inner.placed_absolute |= child.placed_absolute;
        inner.placed_fixed |= child.placed_fixed;
        inner.floats |= child.floats;
        inner.floating |= child.floating;
        inner.top_layer |= child.top_layer;
    }
    let out_of_flow = style.position.is_out_of_flow();
    inner.absolute &= !node.claims.absolute;
    inner.fixed &= !node.claims.fixed;
    inner.placed_absolute &= !node.claims.absolute;
    inner.placed_fixed &= !node.claims.fixed;
    let at_static_position =
        out_of_flow && style.inset.top.is_auto() && style.inset.bottom.is_auto();
    let fixed = style.position == taffy::Position::Fixed;
    Escapes {
        sticky: inner.sticky || style.position == taffy::Position::Sticky,
        absolute: inner.absolute || at_static_position && !fixed,
        fixed: inner.fixed || at_static_position && fixed,
        placed_absolute: inner.placed_absolute || out_of_flow && !fixed,
        placed_fixed: inner.placed_fixed || fixed,
        top_layer: inner.top_layer || node.in_top_layer,
        percent: match node.content {
            Content::Inline(ref inline) => {
                node.children.iter().any(|&id| tree[id].escapes.percent)
                    || inline
                        .relatives
                        .iter()
                        .any(|relative| relative.mover.takes_percent_of_height())
            }
            _ => {
                takes_percent_of_height(style)
                    || node.limits.is_some_and(Limits::stretch_height)
                    || node
                        .movers
                        .iter()
                        .any(|mover| mover.takes_percent_of_height())
            }
        },
        floats: style.float.is_floated() || inner.floats && shares_floats(tree, node),
        floating: style.float.is_floated() || inner.floating,
        solid: solid(tree, id),
    }
}

/// Whether floats in a box reach out of it.
fn shares_floats(tree: &BoxTree<'_>, node: &crate::tree::BoxNode) -> bool {
    // The viewport can take over how the body scrolls.
    let is_body = || {
        let root = node.parent.and_then(|parent| tree[parent].parent);
        root.is_some_and(|root| tree[root].kind == FragmentKind::Viewport)
    };
    matches!(node.content, Content::Inline(_))
        || matches!(node.content, Content::Container)
            && node.style.display == taffy::Display::Block
            && !node.style.position.is_out_of_flow()
            && (!scrolls(&node.style) || is_body())
            && !node
                .style
                .contain
                .establishes_independent_formatting_context()
            && node.style.align_content.keyword == taffy::style::AlignContentKeyword::Normal
}

fn takes_percent_of_height(style: &taffy::Style<style::Atom>) -> bool {
    has_percent_height(style) || is_percent(style.inset.top) || is_percent(style.inset.bottom)
}

pub(crate) fn has_percent_height(style: &taffy::Style<style::Atom>) -> bool {
    use taffy::style::ExpandedDimension;
    !matches!(
        style.size.height.expand(),
        ExpandedDimension::Length(_) | ExpandedDimension::Auto
    ) || is_percent(style.min_size.height)
        || is_percent(style.max_size.height)
}

pub(crate) fn is_percent(value: taffy::LengthPercentageAuto) -> bool {
    use taffy::style::ExpandedLengthPercentageAuto as Expanded;
    !matches!(value.expand(), Expanded::Length(_) | Expanded::Auto)
}

/// Whether margins surely do not collapse through a box, as Taffy decides
/// it after layout: a block container with no height, padding, border or
/// such children lets them through.
fn solid(tree: &BoxTree<'_>, id: Id) -> bool {
    let node = &tree[id];
    let style = &node.style;
    if style.float.is_floated() {
        return false;
    }
    if !matches!(node.content, Content::Container) || style.position.is_out_of_flow() {
        return true;
    }
    let positive = |value: taffy::LengthPercentage| matches!(value.expand(), taffy::style::ExpandedLengthPercentage::Length(px) if px > 0.0);
    let limit = |value: taffy::style::ExpandedLengthPercentageAuto| match value {
        taffy::style::ExpandedLengthPercentageAuto::Length(px) => Some(px),
        _ => None,
    };
    let height = matches!(style.size.height.expand(), taffy::style::ExpandedDimension::Length(px) if px > 0.0)
        && (style.max_size.height.is_auto()
            || limit(style.max_size.height.expand()).is_some_and(|px| px > 0.0));
    style.display != taffy::Display::Block
        || style.overflow.x != taffy::Overflow::Visible
        || style.overflow.y != taffy::Overflow::Visible
        || positive(style.padding.top)
        || positive(style.padding.bottom)
        || positive(style.border.top)
        || positive(style.border.bottom)
        || height
        || limit(style.min_size.height.expand()).is_some_and(|px| px > 0.0)
        || node.children.iter().any(|&child| {
            let child = &tree[child];
            child.escapes.solid && !child.style.position.is_out_of_flow()
        })
}
