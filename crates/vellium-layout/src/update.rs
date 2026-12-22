// SPDX-License-Identifier: MIT
//! Brings the kept box tree and its fragments up to date with the document.
//!
//! A change marks the box of the nearest element that has one. That box is
//! built again in its place, boxes inside it that nothing touched move over
//! as they are, and the cached layouts above it are dropped. Layout and
//! fragment emission then pass over everything that stayed the same.
use std::{collections::HashSet, rc::Rc};

use style::computed_value_flags::ComputedValueFlags;
use vellium_mirror::{Document, LayoutChanges};
use vellium_style::Cascade;
use vellium_types::{NodeId, Size, fragment::FragmentTree};

use crate::{
    Css, Id, LayoutEngine,
    boxes::{Builder, Principals},
    css::{Calcs, containing_block_claims},
    fragments::Emitter,
    scrollbars::{self, Bars},
    tree::{BoxTree, Boxes, Content},
};

/// What layout keeps of the last update.
#[derive(Debug)]
pub(crate) struct Retained {
    boxes: Boxes,
    calcs: Rc<Calcs>,
    root: Id,
    principals: Principals,
    bars: Bars,
    /// Sticky boxes, whose constraints follow their scroll container.
    sticky: HashSet<Id>,
    viewport: Size,
}

impl LayoutEngine {
    /// Updates `fragments` for `changes`, or lays everything out again when
    /// there are none to go by.
    pub(crate) fn update(
        &mut self,
        document: &Document,
        cascade: &Cascade<'_>,
        viewport: Size,
        changes: Option<&LayoutChanges>,
        fragments: &mut FragmentTree,
    ) {
        let measure = self.measure_timings;
        let timer = || measure.then(std::time::Instant::now);
        let start = timer();
        self.sync_fonts(document, cascade);
        let outdated = std::mem::take(&mut self.outdated);
        let changes = changes.filter(|_| !outdated);
        let theme = (!self.hide_scrollbars).then_some(self.scrollbar_theme);
        let mut retained = self.retained.take();
        let mut tree = BoxTree::new(&mut self.fonts, &mut self.lines);
        let mut principals = Principals::new();
        let mut bars = Bars::default();
        let mut sticky = HashSet::new();
        let mut kept_root = None;
        if let Some(old) = &mut retained {
            self.out.clear_marks(&mut old.boxes, fragments);
            tree.boxes = std::mem::take(&mut old.boxes);
            tree.calcs = std::mem::take(&mut old.calcs);
            tree.boxes.epoch = tree.boxes.epoch.wrapping_add(1);
            principals = std::mem::take(&mut old.principals);
            bars = std::mem::take(&mut old.bars);
            sticky = std::mem::take(&mut old.sticky);
            kept_root = Some(old.root);
        }
        let dirty = match (&retained, changes) {
            (Some(old), Some(changes)) if old.viewport == viewport && !tree.calcs.is_crowded() => {
                let mut dirty = Dirty {
                    document,
                    boxes: &tree.boxes,
                    principals: &principals,
                    units: HashSet::new(),
                    seen: HashSet::new(),
                    redecorated: Vec::new(),
                };
                dirty
                    .collect(changes)
                    .then_some((dirty.units, dirty.redecorated))
            }
            _ => None,
        };
        let mut update = Update {
            document,
            cascade,
            images: &mut self.images,
            principals,
            bars,
            sticky,
            out: &mut self.out,
            fragments,
            fresh: Vec::new(),
            rebuilt: Vec::new(),
        };
        let full = dirty.is_none();
        let root = match (dirty, kept_root) {
            (Some((units, redecorated)), Some(root)) => {
                update.rebuild(&mut tree, &units);
                for node in redecorated {
                    if let Some(id) = box_around(document, &update.principals, node) {
                        mark_subtree_stale(&mut tree.boxes, id);
                    }
                }
                root
            }
            (_, old) => {
                if let Some(old) = old {
                    update.discard(&mut tree, old);
                }
                tree.calcs = Rc::default();
                update.principals.clear();
                let none = HashSet::new();
                let root = update.builder(&mut tree, &none).build(viewport);
                update.adopt(&mut tree, root);
                root
            }
        };
        let Update {
            principals,
            mut bars,
            sticky,
            fresh,
            rebuilt,
            ..
        } = update;
        tree.update_stacks(&fresh, &rebuilt, !self.flat_stacks);
        let boxes_done = timer();
        if full || !fresh.is_empty() {
            scrollbars::layout(
                &mut tree, &mut bars, &fresh, &rebuilt, root, document, cascade, viewport, theme,
                full,
            );
        }
        for &id in &sticky {
            tree.boxes.mark_stale(id);
        }
        tree.lines.finish_layout();
        let taffy_done = timer();
        let changed = changes.is_none_or(|c| {
            !(c.content.is_empty() && c.children.is_empty() && c.styles.is_empty())
        });
        if full || changed {
            self.out.flows.document_changed();
        }
        let stable = !full && !changed && changes.is_some_and(|c| c.moved.is_empty());
        let seen = fragments.nodes.seen();
        Emitter::new(
            &mut tree,
            document,
            cascade,
            &mut self.images,
            &principals,
            fragments,
            &mut self.out,
        )
        .emit(root, stable);
        let emitted = taffy_done.map(|done| done.elapsed());
        tree.counts.fragments_changed =
            fragments
                .nodes
                .changes_since(seen)
                .map_or(fragments.nodes.len() as u64, |changes| {
                    self.changed.clear();
                    self.changed.extend(changes);
                    self.changed.len() as u64
                });
        if let (Some(start), Some(boxes_done), Some(taffy_done), Some(emitted)) =
            (start, boxes_done, taffy_done, emitted)
        {
            eprintln!(
                "vellium-layout boxes_us={} taffy_us={} emit_us={} full={full} built={}\n{}",
                (boxes_done - start).as_micros(),
                (taffy_done - boxes_done).as_micros(),
                emitted.as_micros(),
                fresh.len(),
                tree.counts,
            );
        }
        let BoxTree {
            boxes,
            calcs,
            counts,
            ..
        } = tree;
        self.counts = counts;
        self.retained = Some(Retained {
            boxes,
            calcs,
            root,
            principals,
            bars,
            sticky,
            viewport,
        });
    }
}

/// The box of the nearest element at or above a node that has one.
fn box_around(document: &Document, principals: &Principals, node: NodeId) -> Option<Id> {
    std::iter::successors(Some(node), |&node| {
        document
            .flat_parent(node)
            .or_else(|| document.shadow_host(node))
    })
    .find_map(|node| principals.get(&node).copied())
}

fn mark_subtree_stale(boxes: &mut Boxes, id: Id) {
    let mut pending = vec![id];
    while let Some(id) = pending.pop() {
        if boxes.get(id).is_none() {
            continue;
        }
        boxes.mark_stale(id);
        pending.extend_from_slice(&boxes[id].children);
    }
}

/// Finds the boxes that a set of changes makes wrong.
struct Dirty<'a> {
    document: &'a Document,
    boxes: &'a Boxes,
    principals: &'a Principals,
    /// Elements whose own box has to be built again.
    units: HashSet<NodeId>,
    seen: HashSet<NodeId>,
    /// Elements that changed the decorations of all text inside them.
    redecorated: Vec<NodeId>,
}

impl Dirty<'_> {
    /// Returns whether the update can keep the tree. The styles of the root
    /// and body elements reach the viewport, so they start it over.
    fn collect(&mut self, changes: &LayoutChanges) -> bool {
        let root = self.document.root();
        if changes.content.contains(&root) || changes.children.contains_key(&root) {
            return false;
        }
        for &node in &changes.styles {
            if matches!(self.document.html_element(node), Some("html" | "body"))
                || self.document.parent(node) == Some(root)
            {
                return false;
            }
            self.restyled(node);
        }
        for &node in changes.content.iter().chain(changes.children.keys()) {
            if self.document.contains(node) && self.renders(node) {
                self.mark(node);
                if self.numbers_siblings(node) {
                    self.mark_parent(node);
                }
            }
        }
        for &node in &changes.moved {
            // Decorations reach text from wherever it is now.
            self.redecorated.push(node);
        }
        true
    }

    /// Whether the node, or the element around a Text node, has a box or
    /// can have one once its parent's box is built again.
    fn renders(&self, node: NodeId) -> bool {
        if self.document.is_text(node) || self.document.shadow_host(node).is_some() {
            return true;
        }
        self.document
            .computed_style(node)
            .is_some_and(|css| !css.get_display().is_none())
    }

    fn numbers_siblings(&self, node: NodeId) -> bool {
        self.document.html_element(node) == Some("li")
    }

    fn restyled(&mut self, node: NodeId) {
        let css = self.document.computed_style(node);
        let old = self.principals.get(&node).map(|&id| &self.boxes[id]);
        let placed_alike = match (old.and_then(|old| old.css.as_ref()), &css) {
            (Some(old), Some(new)) => same_placement(old, new),
            _ => false,
        };
        if placed_alike {
            self.mark(node);
        } else {
            self.units.insert(node);
            self.mark_parent(node);
        }
        if css.is_some_and(|css| {
            css.flags
                .contains(ComputedValueFlags::HAS_TEXT_DECORATION_LINES)
        }) {
            self.redecorated.push(node);
        }
    }

    fn mark_parent(&mut self, node: NodeId) {
        if let Some(parent) = self.document.flat_parent(node) {
            self.mark(parent);
        }
    }

    fn mark(&mut self, node: NodeId) {
        let mut next = Some(node);
        while let Some(node) = next {
            if !self.seen.insert(node) {
                return;
            }
            if let Some(&id) = self.principals.get(&node) {
                self.units.insert(node);
                // A table resolves its cells' sizes, a fieldset's legend
                // depends on the elements beside it, and a list item puts
                // its marker in the block it begins with.
                let parent = self.boxes[id].parent;
                let in_table = parent
                    .is_some_and(|parent| matches!(self.boxes[parent].content, Content::Table(_)));
                if !in_table
                    && !self.boxes[id].hangs_marker
                    && self.document.html_element(node) != Some("legend")
                {
                    return;
                }
            }
            next = self
                .document
                .flat_parent(node)
                .or_else(|| self.document.shadow_host(node));
        }
    }
}

/// Whether a box with the new style goes where the one with the old style
/// was, so that its parent need not be built again.
fn same_placement(old: &Css, new: &Css) -> bool {
    let (a, b) = (old.get_box(), new.get_box());
    a.display == b.display
        && a.original_display == b.original_display
        && a.position == b.position
        && a.float == b.float
        && a.clear == b.clear
        && old.get_order() == new.get_order()
        && containing_block_claims(old) == containing_block_claims(new)
}

struct Update<'a> {
    document: &'a Document,
    cascade: &'a Cascade<'a>,
    images: &'a mut vellium_assets::ImageCatalog,
    principals: Principals,
    bars: Bars,
    sticky: HashSet<Id>,
    out: &'a mut crate::fragments::Output,
    fragments: &'a FragmentTree,
    /// The boxes this update built.
    fresh: Vec<Id>,
    /// Those of them that took the place of an older one.
    rebuilt: Vec<Id>,
}

impl Update<'_> {
    fn builder<'b, 't>(
        &'b mut self,
        tree: &'b mut BoxTree<'t>,
        dirty: &'b HashSet<NodeId>,
    ) -> Builder<'b, 't> {
        Builder::new(
            tree,
            self.document,
            self.cascade,
            self.images,
            &mut self.principals,
            dirty,
        )
    }

    fn rebuild(&mut self, tree: &mut BoxTree<'_>, units: &HashSet<NodeId>) {
        // Outer boxes first: building one also builds the marked ones in it.
        let mut order: Vec<_> = units
            .iter()
            .filter_map(|owner| {
                let id = *self.principals.get(owner)?;
                Some((tree.boxes.depth(id), id, *owner))
            })
            .collect();
        order.sort_unstable_by_key(|&(depth, id, _)| (depth, usize::from(id)));
        for (_, id, owner) in order {
            if self.principals.get(&owner) != Some(&id)
                || tree
                    .boxes
                    .get(id)
                    .is_none_or(|node| node.owner != owner || node.epoch == tree.boxes.epoch)
            {
                continue;
            }
            let Some(css) = self
                .document
                .computed_style(owner)
                .filter(|css| !css.get_display().is_none())
            else {
                continue;
            };
            let mut builder = self.builder(tree, units);
            let new = builder.make_box(owner, css);
            let parent = builder.tree[id].parent;
            if let Some(parent) = parent {
                builder.fit_into(new, parent);
            }
            // The other boxes know the old one by its id.
            tree.boxes.replace(id, new);
            self.principals.insert(owner, id);
            // A line aligns the boxes in it by their computed style.
            let on_line =
                parent.is_some_and(|parent| matches!(tree[parent].content, Content::Inline(_)));
            let restyled = on_line || tree[new].style != tree[id].style;
            let old = &mut tree[new];
            let emission = crate::tree::Emission {
                fragment: old.emission.fragment.take(),
                stale: true,
                ..std::mem::take(&mut old.emission)
            };
            let (gutter, used_overflow) = (old.gutter, old.used_overflow);
            let (segment, stack, escapes) = (old.segment, old.stack.take(), old.escapes);
            let held = old.held.take();
            // Until it is laid out, the box stands for the old one.
            let cache = std::mem::take(&mut old.cache);
            let (layout, baselines, containing) = (old.layout, old.baselines, old.containing);
            let viewport_source =
                matches!(self.document.html_element(owner), Some("html" | "body"));
            let overflow = old.style.overflow;
            let node = &mut tree[id];
            node.restyled = restyled;
            node.parent = parent;
            node.emission = emission;
            node.gutter = gutter;
            node.cache = cache;
            node.layout = layout;
            node.baselines = baselines;
            node.containing = containing;
            node.segment = segment;
            node.stack = stack;
            node.held = held;
            node.escapes = escapes;
            if viewport_source && used_overflow.is_some() {
                node.used_overflow = used_overflow;
                node.style.overflow = overflow;
            }
            self.adopt(tree, id);
            self.discard(tree, new);
            tree.boxes.touch(id);
            self.rebuilt.push(id);
        }
    }

    /// Links new boxes to each other and to the kept ones among them.
    fn adopt(&mut self, tree: &mut BoxTree<'_>, root: Id) {
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            tree[id].fresh = false;
            self.fresh.push(id);
            if tree[id].style.position == taffy::Position::Sticky {
                self.sticky.insert(id);
            } else {
                self.sticky.remove(&id);
            }
            for index in 0..tree[id].children.len() {
                let child = tree[id].children[index];
                tree[child].parent = Some(id);
                tree[child].segment = None;
                if tree[child].fresh {
                    pending.push(child);
                }
            }
        }
    }

    /// Removes a box and what is left in it. Boxes that this update built or
    /// kept have moved to their new parent.
    fn discard(&mut self, tree: &mut BoxTree<'_>, root: Id) {
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            let node = tree.boxes.remove(id);
            self.out.retire(&node, self.fragments);
            if let Some(stack) = node.stack {
                tree.remove_segments(id, stack.top);
            }
            self.bars.remove(id);
            self.sticky.remove(&id);
            if self.principals.get(&node.owner) == Some(&id) {
                self.principals.remove(&node.owner);
            }
            // Retire fragments in tree order, so that they go to the
            // elements' new fragments in that order.
            pending.extend(node.children.iter().rev().copied().filter(|&child| {
                tree.boxes
                    .get(child)
                    .is_some_and(|node| node.epoch != tree.boxes.epoch)
            }));
        }
    }
}
