// SPDX-License-Identifier: MIT
//! Brings the kept box tree and its fragments up to date with the document.
//!
//! A change marks the box of the nearest element that has one. That box is
//! built again in its place, boxes inside it that nothing touched move over
//! as they are, and the cached layouts above it are dropped. Layout and
//! fragment emission then pass over everything that stayed the same.
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use style::{
    selector_parser::PseudoElement,
    values::{computed::ui::ScrollbarColor, specified::box_::ContainerType},
};
use vellium_mirror::{ChildChanges, ContainerSize, Document, LayoutChanges, container_size};
use vellium_style::Cascade;
use vellium_types::{
    NodeId, Point, Size,
    fragment::{FragmentId, FragmentKind, FragmentTree, shrink_emptied},
};

use crate::{
    Css, Id, LayoutEngine,
    anchored::{Anchors, Shifted, is_noted},
    boxes::{Builder, Principals, viewport_size},
    css::{Calcs, containing_block_claims, is_size_container},
    float_shapes::has_shape,
    foresight::{self, Foresight},
    fragments::Emitter,
    late::{Margins, Planner, Wanted, segments_around},
    reach::Transformed,
    relative::Mover,
    scrollbars::{self, Bars, Carried},
    shaping::Ahead,
    splice::{self, Splice, SpliceFallback},
    stacks::{MAX_APART, Spliced},
    tree::{BoxNode, BoxTree, Boxes, Content, RareParts, Replacement},
};
use rustc_hash::{FxHashMap, FxHashSet};

/// The splice for the box of an element, and the changes it is for.
type Splices<'c> = FxHashMap<NodeId, (Splice, Cow<'c, ChildChanges>)>;

/// The tables, each with whether it is in a flex or grid box or a cell.
type Tables = FxHashMap<Id, bool>;

/// What layout keeps of the last update.
#[derive(Debug)]
pub(crate) struct Retained {
    boxes: Boxes,
    calcs: Rc<Calcs>,
    root: Id,
    principals: Principals,
    bars: Bars,
    /// Sticky boxes, whose constraints follow their scroll container.
    sticky: FxHashSet<Id>,
    tables: Tables,
    transformed: Transformed,
    anchors: Anchors,
    viewport: Size,
}

impl LayoutEngine {
    /// Updates `fragments` for `changes`, or lays everything out again when
    /// there are none to go by or `keep` is not set.
    pub(crate) fn update(
        &mut self,
        document: &Document,
        cascade: &Cascade<'_>,
        viewport: Size,
        changes: Option<&LayoutChanges>,
        keep: bool,
        fragments: &mut FragmentTree,
    ) {
        let measure = self.measure_timings;
        let timer = || measure.then(std::time::Instant::now);
        let start = timer();
        self.sync_fonts(document, cascade);
        let outdated = std::mem::take(&mut self.outdated);
        let all_changes = changes;
        let changes = changes.filter(|_| keep && !outdated);
        let theme = (!self.hide_scrollbars).then_some(self.scrollbar_theme);
        let mut retained = self.retained.take();
        let mut tree = BoxTree::new(&mut self.fonts, &mut self.lines);
        tree.ahead = (!self.one_text_thread).then(|| Ahead::new(self.text_part));
        tree.lists = (!self.one_text_thread).then(Default::default);
        tree.without_shortcuts = self.without_shortcuts;
        // Containers tell their size with their fragments.
        tree.leaves_late = self.late && !document.has_containers();
        let mut principals = Principals::default();
        let mut bars = Bars::default();
        let mut sticky = FxHashSet::default();
        let mut tables = Tables::default();
        let mut kept_root = None;
        if let Some(old) = &mut retained {
            // The pass that makes late fragments follows right after such an update.
            let discards = all_changes.is_none_or(|changes| {
                !(changes.children.is_empty()
                    && changes.styles.is_empty()
                    && changes.content.is_empty())
            });
            if discards {
                self.leftovers.start(old.boxes.len());
            }
            self.out.clear_marks(&mut old.boxes, fragments);
            tree.boxes = std::mem::take(&mut old.boxes);
            tree.calcs = std::mem::take(&mut old.calcs);
            tree.boxes.epoch = tree.boxes.epoch.wrapping_add(1);
            principals = std::mem::take(&mut old.principals);
            bars = std::mem::take(&mut old.bars);
            sticky = std::mem::take(&mut old.sticky);
            tables = std::mem::take(&mut old.tables);
            tree.transformed = std::mem::take(&mut old.transformed);
            tree.anchors = std::mem::take(&mut old.anchors);
            kept_root = Some(old.root);
        }
        let mut restyles_viewport = false;
        let dirty = match (&retained, changes) {
            (Some(_), Some(changes)) if !tree.calcs.is_crowded() => {
                let mut dirty = Dirty {
                    document,
                    cascade,
                    bars: &bars,
                    boxes: &tree.boxes,
                    principals: &principals,
                    units: FxHashSet::default(),
                    whole: FxHashSet::default(),
                    parts: Vec::new(),
                    splices: FxHashMap::default(),
                    rejected: Default::default(),
                    seen: FxHashSet::default(),
                    canvas: false,
                    viewport: false,
                    recolored: BTreeMap::new(),
                    recolored_apart: Vec::new(),
                    takes_styles: FxHashMap::default(),
                };
                let keeps = dirty.collect(changes);
                tree.counts.splices_rejected = dirty.rejected;
                let Dirty {
                    units,
                    whole,
                    parts,
                    splices,
                    canvas,
                    viewport,
                    recolored,
                    recolored_apart,
                    ..
                } = dirty;
                restyles_viewport = viewport;
                let repainted = Repainted(&changes.repainted, recolored_apart);
                keeps.then_some((
                    (units, whole),
                    parts,
                    splices,
                    canvas,
                    recolored,
                    repainted,
                    changes,
                ))
            }
            _ => None,
        };
        let carried = Carried {
            gone: FxHashMap::default(),
            reset: all_changes.map_or_else(FxHashSet::default, |changes| {
                moved_elsewhere(document, &tree.boxes, &principals, changes)
            }),
        };
        let mut update = Update {
            document,
            cascade,
            images: &mut self.images,
            principals,
            bars,
            sticky,
            tables,
            kept_inside: Vec::new(),
            out: &mut self.out,
            leftovers: &mut self.leftovers,
            fragments,
            fresh: Vec::new(),
            rebuilt: Vec::new(),
            spliced: Vec::new(),
            answering: Vec::new(),
            parts_moved: false,
            carried,
        };
        let full = dirty.is_none();
        let resized = retained
            .as_ref()
            .is_some_and(|old| !full && old.viewport != viewport);
        let root = match (dirty, kept_root) {
            (
                Some(((units, whole), parts, splices, canvas, recolored, repainted, changes)),
                Some(root),
            ) => {
                if canvas || resized {
                    tree.boxes.mark_stale(root);
                }
                if resized {
                    Rc::make_mut(&mut tree[root].style).size = viewport_size(viewport);
                    tree.boxes.invalidate(root);
                }
                update.rebuild(&mut tree, &units, &whole, splices);
                update.restyle_parts(&mut tree, &parts);
                update.recolor(&mut tree, &recolored, &repainted);
                for owner in
                    update
                        .out
                        .references
                        .affected(document, cascade.sheets_revision(), changes)
                {
                    if let Some(&id) = update.principals.get(&owner) {
                        tree.boxes.mark_recolored(id);
                    }
                }
                update.check_tables(&mut tree);
                // Decorations reach text from wherever it is now.
                for &node in changes.decorated.iter().chain(&changes.moved) {
                    mark_text_stale(document, &update.principals, &mut tree.boxes, node);
                }
                root
            }
            (_, old) => {
                if let Some(old) = old {
                    update.discard(&mut tree, old);
                }
                tree.calcs = Rc::default();
                update.principals.clear();
                let none = FxHashSet::default();
                let root = update.builder(&mut tree, &none).build(viewport);
                update.adopt(&mut tree, root);
                update.check_tables(&mut tree);
                root
            }
        };
        let Update {
            principals,
            mut bars,
            sticky,
            tables,
            fresh,
            rebuilt,
            spliced,
            answering,
            parts_moved,
            mut carried,
            ..
        } = update;
        if all_changes.is_none() {
            carried.gone.clear();
        }
        if let Some(start) = self.start.take() {
            carried = start;
        }
        tree.update_stacks(&fresh, &rebuilt, spliced, !self.flat_stacks);
        let boxes_done = timer();
        tree.shape_ahead(&fresh);
        let is_long = tree.ahead.as_ref().is_some_and(Ahead::is_on);
        if is_long || resized && !self.one_text_thread {
            let least = self.text_part.unwrap_or(foresight::LEAST);
            tree.foresight = Foresight::new(&tree, root, least);
        }
        let anchor_changes = changes.filter(|_| !full);
        tree.anchors
            .prepare(&mut tree.boxes, document, anchor_changes, &principals);
        if full || resized || parts_moved || !answering.is_empty() || tree.anchors.have_moved() {
            scrollbars::layout(
                &mut tree,
                &mut bars,
                &fresh,
                &answering,
                root,
                document,
                cascade,
                viewport,
                theme,
                full,
                restyles_viewport,
                &carried,
                self.keep_scrollbars,
            );
        }
        tree.finish_anchored(!self.forgets_fallbacks);
        for &id in &sticky {
            tree.boxes.mark_stale(id);
        }
        tree.lines.finish_layout(&mut self.leftovers.lines);
        let taffy_done = timer();
        let changed = changes.is_none_or(|c| {
            c.overlays || !(c.content.is_empty() && c.children.is_empty() && c.styles.is_empty())
        });
        if full || changed {
            self.out.flows.document_changed();
        }
        let stable = !full && !changed && changes.is_some_and(|c| c.moved.is_empty());
        let seen = fragments.nodes.seen();
        let mut wanted = std::mem::take(&mut self.wanted);
        wanted.all |= !tree.leaves_late;
        if tree.boxes.has_segments && (!wanted.all || !self.out.late.is_empty()) {
            let planner = Planner {
                tree: &mut tree,
                fragments,
                principals: &principals,
                scrolled: &wanted.scrolled,
                margins: Margins::new(document, cascade, &mut self.images),
            };
            planner.plan(root, &mut self.out, &wanted);
            self.out.flows.missing.watch(true);
        }
        let mut emitter = Emitter::new(
            &mut tree,
            document,
            cascade,
            &mut self.images,
            &principals,
            fragments,
            &mut self.out,
        );
        emitter.list_ahead(root);
        emitter.emit(root, stable);
        let any_late = !self.out.late.is_empty();
        self.out.flows.missing.watch(any_late);
        let emitted = taffy_done.map(|done| done.elapsed());
        tree.counts.fragments_changed = fragments
            .nodes
            .changes_since(seen)
            // More than that is as good as all of them.
            .filter(|changes| changes.len() <= fragments.nodes.len().max(256))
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
            transformed,
            anchors,
            counts,
            ..
        } = tree;
        self.counts = counts;
        self.leftovers.finish();
        self.retained = Some(Retained {
            boxes,
            calcs,
            root,
            principals,
            bars,
            sticky,
            tables,
            transformed,
            anchors,
            viewport,
        });
    }
}

impl LayoutEngine {
    /// Whether an update with nothing else to do would make any of `wanted`.
    /// Leaves only what is late in it.
    pub(crate) fn is_late(&self, document: &Document, wanted: &mut Wanted) -> bool {
        let late = &self.out.late;
        let Some(retained) = self.retained.as_ref().filter(|_| !late.is_empty()) else {
            return false;
        };
        let (boxes, principals) = (&retained.boxes, &retained.principals);
        wanted.nodes.sort_unstable();
        wanted.nodes.dedup();
        (wanted.nodes)
            .retain(|&node| !segments_around(document, boxes, principals, node).is_empty());
        wanted.groups.retain(|&group| late.contains(group));
        wanted.all || !wanted.nodes.is_empty() || !wanted.groups.is_empty()
    }

    /// Whether any box goes by where others are.
    pub(crate) fn has_anchored_boxes(&self) -> bool {
        let retained = self.retained.as_ref();
        retained.is_some_and(|retained| retained.anchors.is_used())
    }

    /// The insets that the box of an element has through its anchors, where they
    /// are not `auto`.
    pub(crate) fn anchored_insets(&self, owner: NodeId) -> Option<crate::query::UsedInsets> {
        let retained = self.retained.as_ref()?;
        let node = &retained.boxes[*retained.principals.get(&owner)?];
        node.anchored.as_ref().map(|anchored| anchored.insets)
    }

    /// The elements with a sticky box.
    pub(crate) fn sticky_owners(&self) -> impl Iterator<Item = NodeId> + '_ {
        let retained = self.retained.iter();
        retained.flat_map(|retained| retained.sticky.iter().map(|&id| retained.boxes[id].owner))
    }

    /// Takes over how far scrolling moves boxes, and tells whether that moves
    /// the anchor of any box, which the next update then places again.
    pub(crate) fn scroll_anchors(&mut self, shifts: FxHashMap<Shifted, Point>) -> bool {
        let retained = self.retained.as_mut();
        retained.is_some_and(|retained| retained.anchors.scroll(shifts, &retained.principals))
    }

    /// The sizes of the containers whose children wait for one, and unless
    /// `only_new` those of the containers that got new fragments.
    pub(crate) fn container_sizes(
        &self,
        document: &Document,
        fragments: &FragmentTree,
        only_new: bool,
    ) -> Vec<(NodeId, ContainerSize)> {
        let Some(retained) = &self.retained else {
            return Vec::new();
        };
        let made = self.out.made();
        // Going through the shorter list finds the same ones.
        let all = !only_new && document.container_count() <= made.len();
        let mut containers = document.containers(all);
        if !only_new && !all {
            containers.extend(
                made.iter()
                    .filter_map(|id| Some(fragments.nodes.get(&FragmentId(id))?.owner))
                    .filter(|&owner| document.is_container(owner)),
            );
        }
        let size = |id: NodeId| (id, retained.container_size(id));
        containers.into_iter().map(size).collect()
    }
}

impl Retained {
    /// The content box of a size container, on the axes that it answers for.
    /// Another element has none.
    fn container_size(&self, owner: NodeId) -> ContainerSize {
        let none = ContainerSize::default();
        let Some(&id) = self.principals.get(&owner) else {
            return none;
        };
        let node = &self.boxes[id];
        let Some(css) = node.css.as_ref().filter(|css| is_size_container(css)) else {
            return none;
        };
        let layout = &node.layout;
        // As in Chromium, a query does not see the `auto` scrollbars of the
        // container itself, so that they cannot come and go with its answers.
        let edges = (layout.border + layout.padding).sum_axes();
        let mut size = layout.size - edges + node.auto_scrollbars();
        // Chromium asks for the height that percentages inside go by. That of a
        // box with `height: auto` is that of its content, which does not count.
        if node.open_height {
            size.height = 0.0;
        }
        let sizes_block = css.get_container_type().intersects(ContainerType::SIZE);
        container_size(size.width, sizes_block.then_some(size.height))
    }
}

/// Has out-of-flow boxes no longer refer to one that placed them and is gone.
fn release_placed(boxes: &mut Boxes, container: Id, placed: &[Id]) {
    for &id in placed {
        if boxes.get(id).is_some() && boxes[id].containing == Some(container) {
            boxes[id].containing = None;
        }
    }
}

/// The elements that were put somewhere, or whose `display` is new.
fn moved_elsewhere(
    document: &Document,
    boxes: &Boxes,
    principals: &Principals,
    changes: &LayoutChanges,
) -> FxHashSet<NodeId> {
    let inserted = changes.children.values().flat_map(|list| &list.inserted);
    let restyled = changes.styles.difference(&changes.repainted);
    let restyled = restyled.filter(|node| {
        let old = principals.get(node).and_then(|&id| boxes[id].css.as_ref());
        let new = document.computed_style(**node);
        match (old, new) {
            (Some(old), Some(new)) => old.get_box().display != new.get_box().display,
            // One with `display: contents` has no box before and after, and a row of a
            // short table can have none either.
            (None, Some(new)) => {
                let display = new.get_display();
                !display.is_none()
                    && !display.is_contents()
                    && !was_table_part(document, principals, boxes, **node)
            }
            _ => false,
        }
    });
    let moved = changes.moved.iter();
    inserted.chain(moved).chain(restyled).copied().collect()
}

/// Whether an element without a box was a row or a row group with cells.
fn was_table_part(
    document: &Document,
    principals: &Principals,
    boxes: &Boxes,
    node: NodeId,
) -> bool {
    let mut inside = vec![node];
    let cell = loop {
        let Some(next) = inside.pop() else {
            return false;
        };
        if let Some(&id) = principals.get(&next) {
            break id;
        }
        inside.extend(document.flat_children(next).iter().rev());
    };
    let table = boxes.table_of_cell(&boxes[cell]);
    table.is_some_and(|table| match &boxes[table].content {
        Content::Table(table) => table.parts.iter().any(|part| part.owner == node),
        _ => false,
    })
}

/// Marks all boxes in an element. One without a box of its own, such as a
/// wrapper with `display: contents`, stands for those of the elements in it.
fn mark_text_stale(
    document: &Document,
    principals: &Principals,
    boxes: &mut Boxes,
    element: NodeId,
) {
    let mut pending = vec![element];
    while let Some(node) = pending.pop() {
        if let Some(&id) = principals.get(&node) {
            mark_subtree_stale(boxes, id);
        } else {
            pending.extend_from_slice(&document.flat_children(node));
        }
    }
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

/// The elements whose boxes are painted again where they are, with those apart that
/// have rules of their own for scrollbars.
struct Repainted<'a>(&'a BTreeSet<NodeId>, Vec<NodeId>);

impl Repainted<'_> {
    fn contains(&self, node: &NodeId) -> bool {
        self.0.contains(node) || self.1.contains(node)
    }
}

/// Finds the boxes that a set of changes makes wrong.
struct Dirty<'a, 'c> {
    document: &'a Document,
    cascade: &'a Cascade<'a>,
    bars: &'a Bars,
    boxes: &'a Boxes,
    principals: &'a Principals,
    /// Elements whose own box has to be built again, or what is in it.
    units: FxHashSet<NodeId>,
    /// Those of them for which the box itself can be wrong.
    whole: FxHashSet<NodeId>,
    /// Table rows and row groups whose new style moves nothing in the table.
    parts: Vec<NodeId>,
    /// Boxes that only gained or lost children, by their element.
    splices: Splices<'c>,
    /// Child list changes that build a long stack again, by reason.
    rejected: [u64; SpliceFallback::ALL.len()],
    seen: FxHashSet<NodeId>,
    /// Whether the viewport can have another background.
    canvas: bool,
    /// Whether the viewport can scroll in another way, or have other scrollbars.
    viewport: bool,
    /// Elements whose boxes take new styles for themselves or the elements in
    /// them without boxes, without another layout, and whether one of those in
    /// them is painted in another way.
    recolored: BTreeMap<NodeId, bool>,
    /// Those of them that `LayoutChanges::repainted` leaves out, as the rules for
    /// their scrollbars could be others.
    recolored_apart: Vec<NodeId>,
    /// Whether a box can do that.
    takes_styles: FxHashMap<Id, bool>,
}

impl<'c> Dirty<'_, 'c> {
    /// Returns whether the update can keep the tree. The styles of the root
    /// element and the body reach the viewport, so some of them start it over.
    fn collect(&mut self, changes: &'c LayoutChanges) -> bool {
        let root = self.document.root();
        if changes.content.contains(&root) || changes.children.contains_key(&root) {
            return false;
        }
        // Every splice is known before any mark, since the marks from the
        // children themselves stop at one.
        let mut built_again = Vec::new();
        for (node, children) in self.child_changes(changes) {
            if !self.document.contains(node) || !self.renders(node) {
                continue;
            }
            let id = self.principals.get(&node).copied().filter(|&id| {
                self.boxes[id].stack.is_some()
                    || splice::lists_blocks(self.document, self.boxes, id)
            });
            if let Some(id) = id {
                match splice::plan(self.document, self.boxes, self.principals, id, &children) {
                    Ok(splice) => {
                        self.splices.insert(node, (splice, children));
                        continue;
                    }
                    Err(reason) if self.boxes[id].stack.is_some() => {
                        self.rejected[reason as usize] += 1;
                    }
                    Err(_) => {}
                }
            }
            built_again.push(node);
        }
        for node in built_again {
            self.mark(node);
        }
        for &node in &changes.unseen {
            if let Some(around) = self.recolors(node) {
                self.recolored.entry(around).or_default();
            }
        }
        for &node in &changes.styles {
            if changes.repainted.contains(&node)
                && let Some(around) = self.recolors(node)
            {
                *self.recolored.entry(around).or_default() |= around != node;
                continue;
            }
            let is_top = self.document.html_element(node) == Some("html")
                || self.document.parent(node) == Some(root);
            let is_body = self.document.html_element(node) == Some("body");
            if changes.alike_but_parts.contains(&node)
                && self.document.top_layer_order(node).is_none()
                && self.keeps_bars(node, is_top || is_body)
                && self.recolors(node) == Some(node)
            {
                self.recolored.entry(node).or_default();
                self.recolored_apart.push(node);
                self.canvas |= is_top || is_body;
                continue;
            }
            if is_top || is_body {
                if !self.keeps_viewport(node) {
                    return false;
                }
                self.canvas = true;
            }
            if !changes.hidden.contains(&node) || !self.stays_hidden(node) {
                self.restyled(node);
            }
        }
        for &node in &changes.content {
            if self.document.contains(node) && self.renders(node) {
                if !self.document.is_text(node) {
                    self.whole.insert(node);
                }
                self.mark(node);
                let numbers = self.numbers_siblings(node) && !self.is_spliced(node);
                // An attribute can give a cell other rows and columns.
                if numbers || self.cell(node).is_some() {
                    self.mark_parent(node);
                }
            }
        }
        // The viewport takes its background and how it scrolls from the root
        // element or the body.
        let top = self.document.children(root).unwrap_or_default();
        for &node in top {
            if self.units.contains(&node) {
                if !self.keeps_viewport(node) {
                    return false;
                }
                self.canvas = true;
                self.viewport = true;
            }
        }
        let planned = self.splices.len();
        self.splices.retain(|node, _| !self.units.contains(node));
        self.rejected[SpliceFallback::ParentChanged as usize] +=
            (planned - self.splices.len()) as u64;
        true
    }

    /// The nearest element with a box, from `node` up, if that box and the text
    /// in it can take new styles as they are.
    fn recolors(&mut self, node: NodeId) -> Option<NodeId> {
        let mut around = node;
        let id = loop {
            if let Some(&id) = self.principals.get(&around) {
                break id;
            }
            around = self
                .document
                .flat_parent(around)
                .or_else(|| self.document.shadow_host(around))?;
        };
        let boxes = self.boxes;
        let takes = self
            .takes_styles
            .entry(id)
            .or_insert_with(|| takes_styles(boxes, id));
        takes.then_some(around)
    }

    /// Whether the scrollbars of an element, or of the viewport for the root
    /// element and the body, do not depend on what is new in its style, which moves
    /// nothing.
    fn keeps_bars(&self, node: NodeId, is_viewport: bool) -> bool {
        let old = self.principals.get(&node).map(|&id| &self.boxes[id]);
        let old = old.and_then(|old| old.css.as_ref());
        let (Some(old), Some(css)) = (old, self.document.computed_style(node)) else {
            return false;
        };
        let scheme = |css: &Css| css.get_inherited_ui().color_scheme.clone();
        matches!(css.get_scrollbar_color(), ScrollbarColor::Auto)
            && (is_viewport || scheme(old) == scheme(&css))
            && !self.bars.are_styled_by(self.document, self.cascade, node)
    }

    /// Whether the viewport can take what it has from the new style of the root
    /// element or the body in its place, which it notes if there is any.
    fn keeps_viewport(&mut self, node: NodeId) -> bool {
        let old = self.principals.get(&node).map(|&id| &self.boxes[id]);
        let old = old.and_then(|old| old.css.as_ref());
        let (Some(old), Some(new)) = (old, self.document.computed_style(node)) else {
            return false;
        };
        let is_body = self.document.html_element(node) == Some("body");
        let (a, b) = (old.get_box(), new.get_box());
        if crate::css::effective_contain(old) != crate::css::effective_contain(&new)
            || !is_body && !(same_placement(old, &new) && old.writing_mode == new.writing_mode)
            || self.bars.are_styled_by(self.document, self.cascade, node)
        {
            return false;
        }
        self.viewport |= !is_body || a.overflow_x != b.overflow_x || a.overflow_y != b.overflow_y;
        true
    }

    /// The changed child lists. An element whose new style puts its box in
    /// another place, or gives or takes it one, counts as taken out and put in.
    fn child_changes(&self, changes: &'c LayoutChanges) -> BTreeMap<NodeId, Cow<'c, ChildChanges>> {
        let lists = changes.children.iter();
        let mut lists: BTreeMap<_, _> = lists
            .map(|(&node, children)| (node, Cow::Borrowed(children)))
            .collect();
        for &node in changes.styles.difference(&changes.repainted) {
            let Some(parent) = self.document.parent(node) else {
                continue;
            };
            let Some(&list) = self.principals.get(&parent) else {
                continue;
            };
            let new = self.document.computed_style(node);
            let shown = new.as_ref().is_some_and(|css| !css.get_display().is_none());
            let old = self.principals.get(&node).map(|&id| &self.boxes[id]);
            let taken_out = match old {
                Some(old) => {
                    let alike = match (&old.css, &new) {
                        (Some(old), Some(new)) => same_placement(old, new),
                        _ => false,
                    };
                    if alike || old.parent != Some(list) {
                        continue;
                    }
                    true
                }
                None if shown && changes.hidden.contains(&node) => false,
                None => continue,
            };
            let is_new = lists
                .get(&parent)
                .is_some_and(|children| children.inserted.contains(&node));
            if is_new {
                continue;
            }
            let children = lists.entry(parent).or_default().to_mut();
            if taken_out {
                children.removed.insert(node);
            }
            if shown {
                children.inserted.insert(node);
            }
        }
        lists
    }

    /// Whether a splice puts the node's box, if any, in its place, or takes it
    /// away.
    fn is_spliced(&self, node: NodeId) -> bool {
        self.document
            .parent(node)
            .and_then(|parent| self.splices.get(&parent))
            .is_some_and(|(_, children)| {
                children.inserted.contains(&node) || children.removed.contains(&node)
            })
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
            || self.is_in_select(node)
    }

    /// Whether the nearest box around a node is a select, which has the room for
    /// the text of its options also while they are hidden, or an option in a list
    /// box, which shows all of its text.
    fn is_in_select(&self, node: NodeId) -> bool {
        std::iter::successors(Some(node), |&node| self.document.flat_parent(node))
            .find(|node| self.principals.contains_key(node))
            .is_some_and(|node| {
                matches!(self.document.html_element(node), Some("select" | "option"))
            })
    }

    fn numbers_siblings(&self, node: NodeId) -> bool {
        self.document.html_element(node) == Some("li")
    }

    /// Whether an element that had no box has none now, in one that does not
    /// read the styles of such children, as a select box does.
    fn stays_hidden(&self, node: NodeId) -> bool {
        let parent = self.document.parent(node);
        let around = parent.and_then(|parent| self.principals.get(&parent));
        around.is_some_and(|&id| matches!(self.boxes[id].content, Content::Container))
            && parent.is_some_and(|parent| self.document.html_element(parent) != Some("option"))
            && self
                .document
                .computed_style(node)
                .is_some_and(|css| css.get_display().is_none())
    }

    fn restyled(&mut self, node: NodeId) {
        let css = self.document.computed_style(node);
        let old = self.principals.get(&node).map(|&id| &self.boxes[id]);
        let placed_alike = match (old.and_then(|old| old.css.as_ref()), &css) {
            (Some(old), Some(new)) => same_placement(old, new),
            _ => false,
        };
        if placed_alike && self.keeps_table(node, css.as_ref()) {
            self.parts.push(node);
        } else if placed_alike {
            self.whole.insert(node);
            self.mark(node);
            if self.cell(node).is_some() && !self.keeps_cell(node, css.as_ref()) {
                self.mark_parent(node);
            }
        } else {
            self.whole.insert(node);
            self.units.insert(node);
            if !self.is_spliced(node) {
                self.mark_parent(node);
            }
        }
    }

    /// Whether an element has the box of a table row or row group, which can
    /// take a new style without a new layout of the table.
    fn keeps_table(&self, node: NodeId, new: Option<&Css>) -> bool {
        let Some(part) = self.principals.get(&node).map(|&id| &self.boxes[id]) else {
            return false;
        };
        let (Content::Part(content), Some(old), Some(new)) = (&part.content, &part.css, new) else {
            return false;
        };
        let index = content.index;
        let is_in_long_table = || {
            let table = self.boxes.table_of_cell(part).map(|id| &self.boxes[id]);
            matches!(table, Some(BoxNode { content: Content::Table(table), .. })
                if table.is_long && !table.parts[index].is_group)
        };
        let table = self
            .boxes
            .table_of_cell(part)
            .map(|id| &self.boxes[id].content);
        let collapses = matches!(table, Some(Content::Table(table)) if table.collapsed.is_some());
        let (a, b) = (old.get_position(), new.get_position());
        (crate::paint::shows_part(new) || is_in_long_table())
            && ![old, new].into_iter().any(is_noted)
            && a.height == b.height
            && crate::paint::is_collapsed(old) == crate::paint::is_collapsed(new)
            // The table shares them out if it collapses its borders.
            && (!collapses || crate::paint::collapsed_sides(old) == crate::paint::collapsed_sides(new))
            && [&a.top, &a.right, &a.bottom, &a.left] == [&b.top, &b.right, &b.bottom, &b.left]
            // An anonymous cell takes its style from the part, and generated content is in
            // one or is a cell.
            && !part.children.iter().any(|&child| {
                let child = &self.boxes[child];
                child.anonymous || matches!(child.kind, FragmentKind::Before | FragmentKind::After)
            })
            && ![PseudoElement::Before, PseudoElement::After]
                .into_iter()
                .any(|pseudo| self.document.pseudo_style(node, pseudo).is_some())
    }

    /// The box of an element that is a table cell.
    fn cell(&self, node: NodeId) -> Option<&BoxNode> {
        let cell = &self.boxes[*self.principals.get(&node)?];
        cell.cell.is_some().then_some(cell)
    }

    /// Whether the table around a cell with a new style has nothing else to go by
    /// than the layout of the cell.
    fn keeps_cell(&self, node: NodeId, new: Option<&Css>) -> bool {
        let old = self.cell(node).and_then(|cell| cell.css.as_ref());
        let (Some(old), Some(new)) = (old, new) else {
            return false;
        };
        let (a, b) = (old.get_position(), new.get_position());
        a.width == b.width
            && a.height == b.height
            && a.min_width == b.min_width
            && a.max_width == b.max_width
            && crate::boxes::cell_align(old) == crate::boxes::cell_align(new)
            // The row draws its background in the shape of the cells that show.
            && old.get_visibility() == new.get_visibility()
            && crate::paint::same_corners(old, new)
            && (!self.cell(node).is_some_and(|cell| self.boxes.shares_borders(cell))
                || crate::paint::collapsed_sides(old) == crate::paint::collapsed_sides(new))
    }

    /// Whether a cell can get a new box while the table keeps all that it made from
    /// the old one.
    fn stands_in_table(&self, id: Id) -> bool {
        let cell = &self.boxes[id];
        cell.cell.is_some()
            && !cell.anonymous
            // Its borders have the scrollbars in them.
            && (cell.gutter == Default::default() || !self.boxes.shares_borders(cell))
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
                // A table is made from its rows and what is in them, and a fieldset's
                // legend depends on the elements beside it.
                let parent = self.boxes[id].parent;
                let in_table =
                    parent.is_some_and(|parent| self.boxes[parent].content.holds_cells());
                if (!in_table || self.stands_in_table(id))
                    && self.document.html_element(node) != Some("legend")
                {
                    return;
                }
            }
            if self.is_spliced(node) {
                return;
            }
            next = self
                .document
                .flat_parent(node)
                .or_else(|| self.document.shadow_host(node));
        }
    }
}

/// Whether the styles that a box and the lines and generated boxes in it hold
/// are those of elements, and nothing else was made from them.
fn takes_styles(boxes: &Boxes, id: Id) -> bool {
    let node = &boxes[id];
    let plain = match &node.content {
        Content::Container => true,
        Content::Replaced(_) => return true,
        Content::Table(table) => table.collapsed.is_none() && table.column_parts.is_empty(),
        _ => false,
    };
    // The colors of borders that a table collapses come from its cells too.
    let shares_borders = || {
        node.cell.is_some()
            && std::iter::successors(node.parent, |&id| boxes[id].parent)
                .find_map(|id| match &boxes[id].content {
                    Content::Table(table) => Some(table.collapsed.is_some()),
                    _ => None,
                })
                .unwrap_or(true)
    };
    let holds = |id: Id, what: &dyn Fn(&BoxNode) -> bool| {
        let children = boxes[id].children.iter().map(|&child| &boxes[child]);
        children.into_iter().any(what)
    };
    let mut lines = node.children.iter().copied();
    let is_line = |id: &Id| matches!(boxes[*id].content, Content::Inline(_));
    plain
        && !node.anonymous
        && !shares_borders()
        // The styles of anonymous boxes are made from the one around them.
        && !holds(id, &|child| child.anonymous)
        && !lines.any(|id| is_line(&id) && holds(id, &|child| child.anonymous))
}

fn same_css(a: &Option<Css>, b: &Option<Css>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => style::servo_arc::Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// Whether a box with the new style goes where the one with the old style
/// was, so that its parent need not be built again.
fn same_placement(old: &Css, new: &Css) -> bool {
    let (a, b) = (old.get_box(), new.get_box());
    let is_caption =
        a.display.outside() == style::values::specified::box_::DisplayOutside::TableCaption;
    a.display == b.display
        && (!is_caption || old.get_caption_side() == new.get_caption_side())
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
    sticky: FxHashSet<Id>,
    tables: Tables,
    /// The older boxes that new ones took over.
    kept_inside: Vec<Id>,
    out: &'a mut crate::fragments::Output,
    leftovers: &'a mut crate::leftovers::Leftovers,
    fragments: &'a FragmentTree,
    /// The boxes this update built.
    fresh: Vec<Id>,
    /// Those of them that took the place of an older one.
    rebuilt: Vec<Id>,
    spliced: Vec<Spliced>,
    /// The rebuilt and the spliced boxes, outer ones first. Each may answer
    /// its parent differently now.
    answering: Vec<Id>,
    /// Whether a table row or row group got another style in its place.
    parts_moved: bool,
    carried: Carried,
}

impl Update<'_> {
    fn builder<'b, 't>(
        &'b mut self,
        tree: &'b mut BoxTree<'t>,
        dirty: &'b FxHashSet<NodeId>,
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

    fn rebuild(
        &mut self,
        tree: &mut BoxTree<'_>,
        units: &FxHashSet<NodeId>,
        whole: &FxHashSet<NodeId>,
        mut splices: Splices<'_>,
    ) {
        // Outer boxes first: building one also builds the marked ones in it.
        let mut order: Vec<_> = units
            .iter()
            .chain(splices.keys())
            .filter_map(|owner| {
                let id = *self.principals.get(owner)?;
                Some((tree.boxes.depth(id), id, *owner))
            })
            .collect();
        order.sort_unstable_by_key(|&(depth, id, _)| (depth, usize::from(id)));
        for (_, id, owner) in order {
            if let Some((splice, _)) = splices.remove(&owner) {
                // A box built around this one may have made it anew, even with
                // the same id. The new one has its children already.
                if self.principals.get(&owner) == Some(&id)
                    && tree
                        .boxes
                        .get(id)
                        .is_some_and(|node| node.built != tree.boxes.epoch)
                {
                    self.splice(tree, units, splice);
                }
                continue;
            }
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
            if !whole.contains(&owner) && self.refill(tree, units, id, &css) {
                continue;
            }
            let hoisted = std::mem::take(&mut tree[id].hoisted);
            let mut builder = self.builder(tree, units);
            let new = builder.make_box(owner, css);
            let parent = builder.tree[id].parent;
            if parent.is_some_and(|parent| builder.tree[parent].kind == FragmentKind::Viewport) {
                builder.tree.keep_margins_in(new);
            }
            if builder.tree[id].cell.is_some() {
                builder.fit_into_table(new);
                builder.tree[new].in_hidden_track = builder.tree[id].in_hidden_track;
                let old = &builder.tree[id];
                if builder.tree.boxes.shares_borders(old) {
                    let border = old.style.border;
                    Rc::make_mut(&mut builder.tree[new].style).border = border;
                }
            } else if let Some(parent) = parent {
                builder.fit_into(new, parent);
            }
            tree.anchors.forget(id, &tree.boxes[id]);
            release_placed(&mut tree.boxes, id, &hoisted);
            tree[id].fresh = true;
            // The other boxes know the old one by its id.
            tree.boxes.replace(id, new);
            self.principals.insert(owner, id);
            // A line aligns the boxes in it by their computed style.
            let on_line =
                parent.is_some_and(|parent| matches!(tree[parent].content, Content::Inline(_)));
            let has_shape = |id: Id| tree[id].css.as_ref().is_some_and(has_shape);
            // The place of an anchored box is up to its container, and so are the
            // lines beside a shape.
            // An empty cell is not on the baseline of its row.
            let filled = |id: Id| !tree[id].children.is_empty();
            let restyled = on_line
                || tree[id].cell.is_some() && filled(new) != filled(id)
                || tree[new].style != tree[id].style
                || tree[id].anchored.is_some()
                || has_shape(new)
                || has_shape(id);
            let same_style = same_css(&tree[new].css, &tree[id].css);
            let old = &mut tree[new];
            let emission = crate::tree::Emission {
                fragment: old.emission.fragment.take(),
                stale: true,
                outdated: old.emission.outdated || !same_style || whole.contains(&owner),
                ..std::mem::take(&mut old.emission)
            };
            let used_overflow = old.used_overflow;
            let (segment, escapes) = (old.segment, old.escapes);
            // Until it is laid out, the box stands for the old one.
            let cache = std::mem::take(&mut old.cache);
            let (layout, baselines, containing) = (old.layout, old.baselines, old.containing);
            let rare = old.rare.as_mut().map(|rare| RareParts {
                stack: rare.stack.take(),
                held: rare.held.take(),
                containing_inline: rare.containing_inline,
                movers: std::mem::take(&mut rare.movers),
                reach: rare.reach.take(),
                shown: rare.shown,
                ..RareParts::EMPTY
            });
            let (open_height, content_offset) = (old.open_height, old.content_offset);
            let viewport_source =
                matches!(self.document.html_element(owner), Some("html" | "body"));
            let overflow = old.style.overflow;
            let node = &mut tree[id];
            node.restyled = restyled;
            node.parent = parent;
            node.emission = emission;
            node.cache = cache;
            node.layout = layout;
            node.baselines = baselines;
            node.open_height = open_height;
            node.content_offset = content_offset;
            node.containing = containing;
            node.segment = segment;
            node.escapes = escapes;
            if let Some(rare) = rare {
                node.reach = rare.reach;
                node.shown = rare.shown;
                node.containing_inline = rare.containing_inline;
                node.stack = rare.stack;
                node.held = rare.held;
                if !rare.movers.is_empty() {
                    node.claims.absolute |= rare.movers.iter().any(Mover::is_relative);
                    node.movers = rare.movers;
                }
            }
            if viewport_source && used_overflow.is_some() {
                node.used_overflow = used_overflow;
                Rc::make_mut(&mut node.style).overflow = overflow;
            }
            self.adopt(tree, id);
            self.discard(tree, new);
            self.discard_left_out(tree);
            tree.boxes.touch(id);
            self.rebuilt.push(id);
            self.answering.push(id);
        }
    }

    /// Builds what is in a box again where the box itself can stay. Tells whether
    /// it can.
    fn refill(
        &mut self,
        tree: &mut BoxTree<'_>,
        units: &FxHashSet<NodeId>,
        id: Id,
        css: &Css,
    ) -> bool {
        let Some((old, line)) = self.builder(tree, units).refill(id, css) else {
            return false;
        };
        for index in 0..tree[id].children.len() {
            let child = tree[id].children[index];
            tree[child].parent = Some(id);
            tree[child].segment = None;
            if tree[child].fresh {
                self.adopt(tree, child);
            }
        }
        tree[id].emission.below.retain(|child| !old.contains(child));
        // An empty cell is not on the baseline of its row.
        tree[id].restyled |=
            tree[id].cell.is_some() && old.is_empty() != tree[id].children.is_empty();
        for child in old {
            if tree
                .boxes
                .get(child)
                .is_some_and(|node| node.epoch != tree.boxes.epoch)
            {
                self.discard(tree, child);
            }
        }
        self.discard_left_out(tree);
        self.spliced.push(Spliced {
            parent: id,
            segments: Vec::new(),
            joins: false,
            regroup: false,
        });
        // Nothing around a line changes if that gives the same answers.
        if let Some(line) = line.filter(|_| !tree[id].restyled) {
            self.answering.push(line);
        } else {
            if let Some(line) = line {
                tree[line].cache.clear();
            }
            tree.boxes.mark_laid_out(id);
            self.answering.push(id);
        }
        true
    }

    /// Gives table rows and row groups their new style where the table around
    /// them was not built again.
    fn restyle_parts(&mut self, tree: &mut BoxTree<'_>, parts: &[NodeId]) {
        for owner in parts {
            let Some(&id) = self.principals.get(owner) else {
                continue;
            };
            if tree[id].built == tree.boxes.epoch {
                continue;
            }
            tree[id].css = self.document.computed_style(*owner);
            tree.transformed.note(id, &tree.boxes[id]);
            tree.anchors.note_moved(id);
            tree.boxes.mark_stale(id);
            self.parts_moved = true;
        }
    }

    /// Gives the boxes of `elements` and the text and generated boxes in them
    /// the styles that the document has now. Those from elements in `repainted`
    /// are painted again.
    fn recolor(
        &mut self,
        tree: &mut BoxTree<'_>,
        elements: &BTreeMap<NodeId, bool>,
        repainted: &Repainted<'_>,
    ) {
        for (owner, &inside) in elements {
            let (Some(&id), Some(css)) = (
                self.principals.get(owner),
                self.document.computed_style(*owner),
            ) else {
                continue;
            };
            // A new box has them already.
            if tree[id].built != tree.boxes.epoch {
                self.bars.restyle(id, &css);
                self.recolor_box(tree, id, css, repainted);
                // A drawing is made from the styles of the shapes in it.
                if inside
                    && matches!(&tree[id].content, Content::Replaced(of) if matches!(of.1, Replacement::Svg))
                {
                    tree.boxes.mark_recolored(id);
                }
            }
        }
    }

    fn recolor_box(&self, tree: &mut BoxTree<'_>, id: Id, css: Css, repainted: &Repainted<'_>) {
        let generated = self.principals.get(&tree[id].owner) != Some(&id);
        // A first letter also goes by the inline box that its text is in.
        if repainted.contains(&tree[id].owner) || tree[id].kind == FragmentKind::FirstLetter {
            tree.boxes.mark_recolored(id);
        }
        let children = std::mem::take(&mut tree[id].children);
        for &child in &children {
            if matches!(tree[child].content, Content::Inline(_)) {
                self.recolor_line(tree, child, &css, generated, repainted);
            } else {
                self.recolor_inner(tree, child, repainted);
            }
        }
        let node = &mut tree[id];
        node.children = children;
        node.css = Some(css);
        // It can have another transform.
        tree.anchors.note_moved(id);
    }

    /// A paragraph in a box with the style `css`, which the text of generated
    /// boxes has as well.
    fn recolor_line(
        &self,
        tree: &mut BoxTree<'_>,
        id: Id,
        css: &Css,
        generated: bool,
        repainted: &Repainted<'_>,
    ) {
        let node = &mut tree[id];
        node.css = Some(css.clone());
        let around = node.owner;
        // An inline element around the text can have borders on the line.
        let is_repainted = |inner: NodeId| {
            std::iter::successors(Some(inner).filter(|&node| node != around), |&node| {
                self.document
                    .flat_parent(node)
                    .or_else(|| self.document.shadow_host(node))
                    .filter(|_| node != around)
            })
            .any(|node| repainted.contains(&node))
        };
        let mut paints = repainted.contains(&around);
        let Content::Inline(inline) = &mut node.content else {
            unreachable!("a paragraph")
        };
        inline.restyle(|owner, is_letter| {
            paints = paints || is_repainted(owner);
            if generated {
                Some(css.clone())
            } else if is_letter {
                self.cascade
                    .first_letter_style(self.document, around, owner)
            } else {
                self.document.computed_style(owner)
            }
        });
        let children = std::mem::take(&mut node.children);
        for &child in &children {
            paints = paints || is_repainted(tree[child].owner);
            self.recolor_inner(tree, child, repainted);
        }
        tree[id].children = children;
        if paints {
            tree.boxes.mark_recolored(id);
        }
    }

    /// A box in another one. Those of elements take their own turn.
    fn recolor_inner(&self, tree: &mut BoxTree<'_>, id: Id, repainted: &Repainted<'_>) {
        let node = &mut tree[id];
        let owner = node.owner;
        for mover in &mut node.movers {
            if let Some(css) = self.document.computed_style(mover.owner) {
                mover.css = css;
            }
        }
        let node = &tree[id];
        let css = match node.kind {
            FragmentKind::Before => self.document.pseudo_style(owner, PseudoElement::Before),
            FragmentKind::After => self.document.pseudo_style(owner, PseudoElement::After),
            FragmentKind::FirstLetter => {
                let text = node.children.first().map(|&text| &tree[text].content);
                let around = match text {
                    Some(Content::Inline(text)) => text.first_owner(),
                    _ => None,
                };
                self.cascade
                    .first_letter_style(self.document, owner, around.unwrap_or(owner))
            }
            FragmentKind::Marker => self.cascade.marker_style(self.document, owner),
            _ if matches!(
                node.content,
                Content::InlineEdge(_) | Content::InlineMark(_)
            ) =>
            {
                self.document.computed_style(owner)
            }
            _ => None,
        };
        if let Some(css) = css {
            self.recolor_box(tree, id, css, repainted);
        }
    }

    /// Takes boxes out of another and builds those that go into it. In a long
    /// stack, the segments they were in or come to are cut again later.
    fn splice(&mut self, tree: &mut BoxTree<'_>, units: &FxHashSet<NodeId>, splice: Splice) {
        let Splice {
            parent,
            removed,
            inserted,
            passed,
        } = splice;
        tree.counts.siblings_passed += passed as u64;
        let stacked = tree[parent].stack.is_some();
        let changes = !removed.is_empty() || !inserted.is_empty();
        let mut segments = Vec::new();
        let (mut joins, mut regroup) = (false, false);
        for &id in removed.iter().filter(|_| stacked) {
            if let Some(segment) = tree[id].segment.take() {
                tree[segment].children.retain(|&item| item != id);
                segments.push(segment);
                continue;
            }
            // One that stands apart.
            joins = true;
            for forward in [false, true] {
                let beside = tree.boxes.beside(id, forward);
                segments.extend(beside.map(|item| tree[item].segment.unwrap_or(item)));
            }
            tree.segments_of(parent).retain(|&item| item != id);
        }
        splice::take_out(&mut tree[parent].children, &removed);
        for (after, elements) in inserted {
            let mut items = Vec::with_capacity(elements.len());
            for owner in elements {
                let css = self.document.computed_style(owner).expect("a styled child");
                let mut builder = self.builder(tree, units);
                let item = builder.make_box(owner, css);
                builder.fit_into(item, parent);
                tree[item].parent = Some(parent);
                if tree[item].fresh {
                    self.adopt(tree, item);
                }
                items.push(item);
            }
            splice::put_after(&mut tree[parent].children, after, &items);
            if !stacked {
                for &item in &items {
                    tree[item].segment = None;
                }
                continue;
            }
            let segment = match after {
                Some(after) => tree[after].segment,
                None => tree.first_leaf(parent),
            };
            let Some(segment) = segment else {
                // They come beside one that stands apart, and so do that at first.
                for &item in &items {
                    tree[item].segment = None;
                }
                regroup |= items.len() > 2 * MAX_APART;
                splice::put_after(tree.segments_of(parent), after, &items);
                segments.extend(items);
                continue;
            };
            for &item in &items {
                tree[item].segment = Some(segment);
            }
            splice::put_after(&mut tree[segment].children, after, &items);
            segments.push(segment);
        }
        // Boxes that moved within the list are in it again.
        for id in removed {
            if tree[id].epoch != tree.boxes.epoch {
                self.discard(tree, id);
            }
        }
        self.discard_left_out(tree);
        segments.retain(|&id| {
            let node = tree.boxes.get(id);
            node.is_some_and(|node| node.parent == Some(parent))
        });
        // Many changes can be in one segment.
        segments.sort_unstable_by_key(|&segment| usize::from(segment));
        segments.dedup();
        if stacked && (!segments.is_empty() || joins) {
            tree.counts.stacks_spliced += 1;
        } else if !stacked && changes {
            tree.counts.lists_spliced += 1;
            tree.boxes.mark_stale(parent);
        } else {
            return;
        }
        self.spliced.push(Spliced {
            parent,
            segments,
            joins,
            regroup,
        });
        self.answering.push(parent);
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
            tree.transformed.note(id, &tree.boxes[id]);
            tree.anchors.note(id, &tree.boxes[id]);
            for index in 0..tree[id].children.len() {
                let child = tree[id].children[index];
                tree[child].parent = Some(id);
                tree[child].segment = None;
                if tree[child].fresh {
                    pending.push(child);
                } else {
                    self.kept_inside.push(child);
                }
            }
        }
    }

    /// Has the tables measured again that came into a flex or grid box or a
    /// cell or out of one. The boxes between can all be older ones.
    fn check_tables(&mut self, tree: &mut BoxTree<'_>) {
        for &id in &self.fresh {
            if tree
                .boxes
                .get(id)
                .is_some_and(|node| matches!(node.content, Content::Table(_)))
            {
                self.tables
                    .insert(id, crate::table::in_flex_grid_or_cell(tree, id));
            }
        }
        // A new box around a few older ones is no reason to go through all tables.
        let mut within = Vec::new();
        let mut left = self.tables.len();
        while left > 0
            && let Some(id) = self.kept_inside.pop()
        {
            left -= 1;
            if let Some(node) = tree.boxes.get(id) {
                self.kept_inside.extend(&node.children);
                if self.tables.contains_key(&id) {
                    within.push(id);
                }
            }
        }
        if !self.kept_inside.is_empty() {
            within = self.tables.keys().copied().collect();
        }
        for id in within {
            let now = crate::table::in_flex_grid_or_cell(tree, id);
            if self.tables.insert(id, now) != Some(now) {
                tree.boxes.invalidate(id);
            }
        }
    }

    /// Removes the rows that did not go back into the row groups that were kept.
    fn discard_left_out(&mut self, tree: &mut BoxTree<'_>) {
        for row in std::mem::take(&mut tree.boxes.left_out) {
            let is_old = |node: &BoxNode| node.epoch != tree.boxes.epoch;
            if tree.boxes.get(row).is_some_and(is_old) {
                self.discard(tree, row);
            }
        }
    }

    /// Removes a box and what is left in it. Boxes that this update built or
    /// kept have moved to their new parent.
    fn discard(&mut self, tree: &mut BoxTree<'_>, root: Id) {
        let document = self.document;
        let owner = tree[root].owner;
        let mut pending = vec![(root, owner, !document.is_connected(owner))];
        while let Some((id, around, is_gone)) = pending.pop() {
            let mut node = tree.boxes.remove(id);
            let is_gone = match node.owner {
                owner if owner == around || document.parent(owner) == Some(around) => is_gone,
                owner => !document.is_connected(owner),
            };
            tree.anchors.forget(id, &node);
            release_placed(&mut tree.boxes, id, &node.hoisted);
            if let (Content::Inline(inline), Some(css), false) = (&node.content, &node.css, is_gone)
            {
                tree.lines.keep(node.owner, inline, css);
            }
            self.out.retire(&node, self.fragments, is_gone);
            let axes = scrollbars::axes(node.gutter);
            if axes != [false; 2] {
                self.carried
                    .gone
                    .insert((node.owner, node.kind as u8), axes);
            }
            if let Some(stack) = node.rare.as_mut().and_then(|rare| rare.stack.take()) {
                tree.remove_segments(id, stack.top);
            }
            self.bars.remove(id);
            self.sticky.remove(&id);
            self.tables.remove(&id);
            tree.transformed.forget(id);
            if self.principals.get(&node.owner) == Some(&id) {
                self.principals.remove(&node.owner);
                shrink_emptied(&mut self.principals);
            }
            // Retire fragments in tree order, so that they go to the
            // elements' new fragments in that order.
            let is_left = |child: &Id| {
                let child = tree.boxes.get(*child);
                child.is_some_and(|child| child.epoch != tree.boxes.epoch)
            };
            let children = node.children.iter().rev().copied().filter(is_left);
            pending.extend(children.map(|child| (child, node.owner, is_gone)));
            self.leftovers.keep(node);
        }
    }
}
