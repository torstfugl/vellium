// SPDX-License-Identifier: MIT
//! Makes fragments from the laid-out box tree. The fragments of boxes that
//! neither changed nor moved are kept, so the walk goes only where layout
//! left a mark.
use std::{
    collections::{BTreeSet, VecDeque, hash_map::Entry},
    sync::Arc,
};

use rustc_hash::FxHashMap;
use style::{properties::ComputedValues, values::specified::box_::Contain};
use vellium_assets::{ImageCatalog, Resources};
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_text::{Fonts, TextBrush};
use vellium_types::{
    NodeId, Point, Rect, Size,
    fragment::{
        Edges, Fragment, FragmentContent, FragmentId, FragmentKind, FragmentTree, Fragments,
        InsertionCaret, KEPT_ROOM, PaintColor, PaintValues, PointerEvents, PropertyValues,
        SvgGeometry,
    },
    pages::IdSet,
    render::FontInstanceId,
};

use crate::{
    Css, Id,
    boxes::Principals,
    editing,
    late::Late,
    paint,
    svg_refs::References,
    text_flow::Flows,
    tree::{BoxNode, BoxTree, Content, Context, Ids},
};

mod boxes;
mod caret;
pub(crate) mod glyphs;
mod highlight;
pub(crate) mod ink;
mod lines;
mod recolor;
mod referred;
mod text_line;
use boxes::New;
pub(crate) use lines::Placed;

type IdKey = (NodeId, u8);

/// The document's caret is a line too, but keeps its id apart from those of
/// the paragraph it is in, or the two would trade ids with every edit.
const CARET: u8 = u8::MAX;

/// Gives new fragments the ids of those they replace, in order, so that an
/// element's fragments keep theirs across updates.
#[derive(Debug, Default)]
pub(crate) struct FragmentIds {
    retired: FxHashMap<IdKey, Retired>,
    /// Those of the paragraph whose fragments are made again now, which come
    /// after the others. It mostly takes all of them back.
    own: Vec<Option<(IdKey, FragmentId)>>,
    /// Those of elements that are no longer in the document, which nothing takes.
    gone: Vec<FragmentId>,
    last: u64,
}

/// A paragraph with more fragments finds their ids by element.
const FEW: usize = 64;

/// Ids in the order they came. Most elements have one of each kind.
#[derive(Debug, Default)]
struct Retired {
    first: Option<FragmentId>,
    rest: VecDeque<FragmentId>,
}

impl Retired {
    fn push(&mut self, id: FragmentId) {
        if self.first.is_none() {
            self.first = Some(id);
        } else {
            self.rest.push_back(id);
        }
    }

    fn pop(&mut self) -> Option<FragmentId> {
        std::mem::replace(&mut self.first, self.rest.pop_front())
    }

    fn all(self) -> impl Iterator<Item = FragmentId> {
        self.first.into_iter().chain(self.rest)
    }
}

impl FragmentIds {
    pub fn retire(&mut self, fragment: &Fragment) {
        self.retire_as((fragment.owner, fragment.kind as u8), fragment.id);
    }

    fn retire_as(&mut self, key: IdKey, id: FragmentId) {
        self.retired.entry(key).or_default().push(id);
    }

    /// Retires the fragments of a paragraph that is about to get others.
    fn retire_own(&mut self, nodes: &Fragments, placed: &[Placed]) {
        self.release_own();
        let fragments = placed.iter().filter_map(|placed| nodes.get(&placed.id));
        for fragment in fragments {
            if placed.len() > FEW {
                self.retire(fragment);
            } else {
                let key = (fragment.owner, fragment.kind as u8);
                self.own.push(Some((key, fragment.id)));
            }
        }
    }

    /// Leaves what the paragraph did not take back to others.
    fn release_own(&mut self) {
        let mut own = std::mem::take(&mut self.own);
        for (key, id) in own.drain(..).flatten() {
            self.retire_as(key, id);
        }
        self.own = own;
    }

    fn next(&mut self, owner: NodeId, kind: FragmentKind) -> FragmentId {
        self.next_as((owner, kind as u8))
    }

    fn next_as(&mut self, key: IdKey) -> FragmentId {
        if !self.retired.is_empty()
            && let Some(id) = self.retired.get_mut(&key).and_then(Retired::pop)
        {
            return id;
        }
        let is_known = |own: &&mut Option<_>| own.is_some_and(|(known, _)| known == key);
        if let Some((_, id)) = self.own.iter_mut().find(is_known).and_then(Option::take) {
            return id;
        }
        self.last = self
            .last
            .checked_add(1)
            .expect("fragment id space exhausted");
        FragmentId(self.last)
    }

    /// The ids that no fragment took, but those of carets.
    fn unclaimed(&mut self) -> Vec<FragmentId> {
        self.release_own();
        let mut ids = std::mem::take(&mut self.gone);
        let unclaimed = self.retired.extract_if(|key, _| key.1 != CARET);
        ids.extend(unclaimed.flat_map(|(_, ids)| ids.all()));
        if self.retired.capacity() > KEPT_ROOM {
            self.retired.shrink_to_fit();
        }
        ids
    }

    fn unclaimed_carets(&mut self) -> Vec<FragmentId> {
        let ids = self.retired.drain();
        ids.flat_map(|(_, ids)| ids.all()).collect()
    }
}

/// What layout knows about the current fragments besides the tree itself.
#[derive(Debug, Default)]
pub(crate) struct Output {
    pub ids: FragmentIds,
    pub editing: editing::Fields,
    pub document_caret: Option<(FragmentId, Rect)>,
    pub table_parts: crate::table::Parts,
    /// Anonymous table boxes, which queries for their owner skip.
    pub anonymous: BTreeSet<FragmentId>,
    pub flows: Flows,
    /// The insertion caret of the focused form control.
    field_caret: Option<InsertionCaret>,
    marks: Marks,
    /// The root or body element whose background paints on the viewport.
    propagation: Option<Id>,
    pass: u32,
    /// Fragments made since the last `take_changes`, without those that only
    /// moved.
    made: IdSet,
    /// Those of them that are neither lines nor text.
    made_boxes: IdSet,
    removed: Vec<Arc<Fragment>>,
    /// Groups that moved across since the last `take_changes`.
    shifted: Vec<FragmentId>,
    /// Whether anything but text came, went or is at another place since
    /// someone took this.
    pub moved: bool,
    ink: ink::BlockInk,
    pub references: References,
    pub late: Late,
}

/// What the document selection added to the fragments of the paragraphs.
#[derive(Debug, Default)]
struct Marks {
    /// Paragraphs with text that an IME is composing.
    composed: Vec<Id>,
    painted: highlight::Painted,
    /// The caret and the box it was added to.
    caret: Option<(FragmentId, FragmentId)>,
}

#[derive(Debug, Default)]
pub(crate) struct Changes {
    pub made: IdSet,
    /// Those of them that are neither lines nor text, which are most.
    pub made_boxes: IdSet,
    pub removed: Vec<Arc<Fragment>>,
    /// Groups that moved across, which moves the device phase of the
    /// glyphs below them.
    pub shifted: Vec<FragmentId>,
}

impl Output {
    pub fn take_changes(&mut self) -> Changes {
        Changes {
            made: std::mem::take(&mut self.made),
            made_boxes: std::mem::take(&mut self.made_boxes),
            removed: std::mem::take(&mut self.removed),
            shifted: std::mem::take(&mut self.shifted),
        }
    }

    fn make(&mut self, id: FragmentId, kind: FragmentKind) {
        self.made.insert(id.0);
        if !matches!(kind, FragmentKind::Line | FragmentKind::Text) {
            self.made_boxes.insert(id.0);
        }
    }

    fn unmake(&mut self, id: FragmentId) {
        self.made.remove(id.0);
        self.made_boxes.remove(id.0);
    }

    /// The fragments made since the last `take_changes`.
    pub fn made(&self) -> &IdSet {
        &self.made
    }

    /// Forgets what a removed box put out. Its fragments stay in the tree
    /// until no new fragment takes their id, which none does if its element `is_gone`.
    pub fn retire(&mut self, node: &BoxNode, tree: &FragmentTree, is_gone: bool) {
        if let Some(id) = node.emission.fragment {
            if is_gone {
                self.ids.gone.push(id);
            } else if let Some(fragment) = tree.nodes.get(&id) {
                self.ids.retire(fragment);
            }
            if !self.anonymous.is_empty() {
                self.anonymous.remove(&id);
            }
        }
        match &node.content {
            Content::Inline(inline) => {
                let ids = inline.placed.iter().map(|placed| placed.id);
                self.ids.gone.extend(ids.filter(|_| is_gone));
                for placed in inline.placed.iter().filter(|_| !is_gone) {
                    if let Some(fragment) = tree.nodes.get(&placed.id) {
                        self.ids.retire(fragment);
                    }
                }
                if let Some(flow) = inline.flow {
                    self.flows.remove(flow);
                }
                if inline.edit.is_some() {
                    self.forget_field(node.owner);
                }
            }
            Content::Table(table) => {
                let rows = table.parts.iter().map(|part| part.owner);
                let columns = table.column_parts.iter().map(|part| part.owner);
                for owner in rows.chain(columns) {
                    self.table_parts.remove(&owner);
                }
            }
            _ => {}
        }
    }

    /// Whether the paragraphs have no highlights, which are added to their fragments.
    pub fn has_no_highlights(&self) -> bool {
        self.marks.painted.is_empty()
    }

    fn forget_field(&mut self, owner: NodeId) {
        self.editing.remove(&owner);
        self.field_caret = self.field_caret.filter(|caret| caret.host != owner);
    }

    /// Takes the composition and caret back out, before the paragraphs under
    /// them can change. Highlights stay on the paragraphs that keep them.
    pub fn clear_marks(&mut self, boxes: &mut crate::tree::Boxes, tree: &mut FragmentTree) {
        for id in std::mem::take(&mut self.marks.composed) {
            if boxes.get(id).is_some() {
                boxes.mark_stale(id);
            }
        }
        if let Some((parent, caret)) = self.marks.caret.take() {
            if let Some(fragment) = tree.nodes.get(&caret) {
                self.ids.retire_as((fragment.owner, CARET), caret);
            }
            if let Some(parent) = tree.nodes.get_mut(&parent) {
                let children = std::mem::take(&mut parent.children).into_vec();
                parent.children = children.into_iter().filter(|&id| id != caret).collect();
            }
        }
        self.document_caret = None;
    }
}

/// Whether a timeline finds a fragment and what is in it at the same place as
/// before.
fn stays(old: &Fragment, new: &Fragment) -> bool {
    let place = |fragment: &Fragment| {
        let Fragment { border_box, .. } = *fragment;
        let stacking = &fragment.style.stacking;
        let scroll = fragment.scroll.as_deref();
        (
            (fragment.owner, fragment.kind, fragment.parent),
            fragment.containing_block,
            border_box.origin,
            // The end of a line goes with its text.
            (fragment.kind != FragmentKind::Line).then_some(border_box.size),
            (fragment.padding, fragment.border),
            (stacking.position, stacking.display, stacking.floating),
            scroll.map(|scroll| {
                let scrolls = (scroll.scroll_x, scroll.scroll_y);
                (scroll.scrollport, scroll.content, scroll.pixel, scrolls)
            }),
            fragment.sticky.as_deref().copied(),
        )
    };
    // The shapes in an SVG have no fragments.
    !matches!(new.content, FragmentContent::Svg(_)) && place(old) == place(new)
}

/// What a box takes from the box or line around it.
#[derive(Clone, Copy)]
struct Around {
    fragment: Option<FragmentId>,
    origin: Point,
    content: Rect,
    scroll_owner: NodeId,
    /// A changed scroll container reaches the sticky boxes further down.
    deep: bool,
}

/// The paint values made in one pass, which fragments of the same style share.
/// Each is found by the address of its style, which the entry keeps alive.
#[derive(Default)]
struct Paints {
    text: FxHashMap<*const ComputedValues, Painted>,
    /// What the last box of each style paints with.
    boxes: FxHashMap<*const ComputedValues, Painted>,
    /// The values of the parts of inline boxes on a line, by which ends of the box
    /// they have.
    slices: FxHashMap<(*const ComputedValues, [bool; 2]), Painted>,
}

type Painted = (Css, Arc<PaintValues>);

impl Paints {
    fn text(&mut self, css: &Css) -> Arc<PaintValues> {
        let shared = self.text.entry(&raw const **css);
        let (_, shared) = shared.or_insert_with(|| (css.clone(), Arc::new(paint::text(css))));
        Arc::clone(shared)
    }

    /// The values of a part of an inline box, with these `ends` of the box.
    fn slice(
        &mut self,
        css: &Css,
        ends: [bool; 2],
        sizes: paint::BoxSizes,
        resources: Resources<'_>,
        images: &mut ImageCatalog,
    ) -> Arc<PaintValues> {
        let key = (&raw const **css, ends);
        if let Some((_, values)) = self.slices.get(&key) {
            return Arc::clone(values);
        }
        let mut values = paint::project(css, resources, images, sizes, Default::default());
        untransformed(&mut values.properties);
        let [left, right] = ends;
        if !left {
            values.box_paint.radii[0] = Default::default();
            values.box_paint.radii[3] = Default::default();
        }
        if !right {
            values.box_paint.radii[1] = Default::default();
            values.box_paint.radii[2] = Default::default();
        }
        let values = Arc::new(values);
        // All others go by the style alone.
        if !paint::clips_by_size(css) {
            let entry = (css.clone(), Arc::clone(&values));
            self.slices.insert(key, entry);
        }
        values
    }

    /// The size and the place of a box can also decide its values.
    fn boxed(&mut self, css: &Css, values: PaintValues) -> Arc<PaintValues> {
        match self.boxes.entry(&raw const **css) {
            Entry::Occupied(last) => {
                let (_, shared) = last.into_mut();
                if **shared != values {
                    *shared = Arc::new(values);
                }
                Arc::clone(shared)
            }
            Entry::Vacant(first) => {
                let (_, shared) = first.insert((css.clone(), Arc::new(values)));
                Arc::clone(shared)
            }
        }
    }
}

/// The fonts of the runs in one pass, by what they are drawn with and the
/// address of their style, which the entry keeps alive.
#[derive(Default)]
struct RunFonts(FxHashMap<RunFont, (Option<Css>, FontInstanceId)>);

/// The style, the font with its number in its file, and the size.
type RunFont = (Option<*const ComputedValues>, u64, u32, u32);

impl RunFonts {
    fn of(
        &mut self,
        run: &parley::Run<'_, TextBrush>,
        css: Option<&Css>,
        fonts: &mut Fonts,
    ) -> FontInstanceId {
        let font = run.font();
        let coords = run.normalized_coords();
        let mut intern = || {
            let synthesis = css.map_or_else(Default::default, |css| {
                fonts.synthesis(font, run.synthesis(), css.get_font())
            });
            let coords: Vec<_> = coords.iter().map(|coord| coord.to_bits()).collect();
            fonts.intern(font, run.font_size(), &coords, synthesis)
        };
        // The style decides on the axes too, but not alone.
        if !coords.is_empty() {
            return intern();
        }
        let style = css.map(|css| &raw const **css);
        let key = (style, font.data.id(), font.index, run.font_size().to_bits());
        self.0
            .entry(key)
            .or_insert_with(|| (css.cloned(), intern()))
            .1
    }
}

pub(crate) struct Emitter<'a, 'b> {
    tree: &'a mut BoxTree<'b>,
    document: &'a Document,
    cascade: &'a Cascade<'a>,
    resources: Resources<'a>,
    images: &'a mut ImageCatalog,
    principals: &'a Principals,
    fragments: &'a mut FragmentTree,
    out: &'a mut Output,
    empty_paint: Arc<PaintValues>,
    paints: Paints,
    fonts: RunFonts,
    recolored: recolor::Recolored,
    /// Inline SVGs by their markup. A page repeats its icons.
    drawings: FxHashMap<String, Arc<SvgGeometry>>,
}

impl<'a, 'b> Emitter<'a, 'b> {
    pub fn new(
        tree: &'a mut BoxTree<'b>,
        document: &'a Document,
        cascade: &'a Cascade<'a>,
        images: &'a mut ImageCatalog,
        principals: &'a Principals,
        fragments: &'a mut FragmentTree,
        out: &'a mut Output,
    ) -> Self {
        Self {
            tree,
            document,
            cascade,
            resources: cascade.resources(),
            images,
            principals,
            fragments,
            out,
            empty_paint: Arc::default(),
            paints: Paints::default(),
            fonts: RunFonts::default(),
            recolored: Default::default(),
            drawings: FxHashMap::default(),
        }
    }

    /// Has other threads list the glyphs of the text to emit, if there is much.
    pub fn list_ahead(&mut self, root: Id) {
        glyphs::list_ahead(self.tree, self.out, root);
    }

    /// Brings the fragments up to date with the boxes below `root`. `stable`
    /// says that nothing in the document changed but its selection and highlights.
    pub fn emit(mut self, root: Id, stable: bool) {
        self.out.pass = self.out.pass.wrapping_add(1);
        // A group's id is never given to another segment, whose items would
        // otherwise keep their place in the old one's space.
        let dropped = std::mem::take(&mut self.tree.boxes.dropped);
        self.remove(dropped);
        let around = Around {
            fragment: None,
            origin: Point::default(),
            content: Rect::default(),
            scroll_owner: self.document.root(),
            deep: false,
        };
        self.fragments.root = self.visit(root, around);
        let (highlights, revisit) = self.plan_highlights(stable);
        if revisit {
            self.out.pass = self.out.pass.wrapping_add(1);
            self.visit(root, around);
            self.out.flows.take_changes();
        }
        self.underline_composition();
        self.paint_highlights(highlights);
        // The caret looks for a fragment of its element among all of them.
        let unclaimed = self.out.ids.unclaimed();
        self.remove(unclaimed);
        self.fragments.caret = self.out.field_caret;
        self.out.document_caret = self.paint_document_caret();
        let carets = self.out.ids.unclaimed_carets();
        self.remove(carets);
    }

    fn remove(&mut self, ids: Vec<FragmentId>) {
        for id in ids {
            self.out.unmake(id);
            if let Some(fragment) = self.fragments.nodes.remove(&id) {
                self.out.moved |= fragment.kind != FragmentKind::Text;
                self.out.removed.push(fragment);
            }
        }
    }

    fn note_place(&mut self, fragment: &Fragment) {
        let old = self.fragments.nodes.get(&fragment.id);
        self.out.moved |=
            fragment.kind != FragmentKind::Text && !old.is_some_and(|old| stays(old, fragment));
    }

    fn insert(&mut self, fragment: Fragment) {
        self.note_place(&fragment);
        self.out.make(fragment.id, fragment.kind);
        self.fragments.nodes.insert(fragment.id, fragment);
    }

    /// Visits a box and whatever below it needs new fragments, and returns
    /// the box's fragment.
    fn visit(&mut self, id: Id, around: Around) -> FragmentId {
        self.tree.counts.boxes_visited += 1;
        let node = &self.tree[id];
        let containing = node.containing;
        let from = containing.map_or(around.origin, |block| self.tree[block].emission.origin);
        let moved_by = self.tree.moved_by(id);
        let origin = Point {
            x: from.x + node.layout.location.x + moved_by.x,
            y: from.y + node.layout.location.y + moved_by.y,
        };
        // A line and the inline boxes on it have no fragments yet while their
        // boxes are visited, and the ids can still have those of another box.
        let on_line = node
            .parent
            .is_some_and(|parent| self.tree[parent].kind == FragmentKind::Line);
        let parent = around
            .fragment
            .filter(|_| !on_line)
            .and_then(|parent| self.fragments.nodes.get(&parent));
        let in_part = node
            .parent
            .is_some_and(|parent| matches!(self.tree[parent].content, Content::Part(_)));
        let context = Context {
            parent: around.fragment,
            containing: containing
                .and_then(|block| self.tree[block].emission.fragment)
                .or(node.containing_inline)
                .or(match parent {
                    // The table contains the cells in its rows too.
                    Some(part) if in_part => part.containing_block,
                    Some(group) if group.kind == FragmentKind::Group => group.containing_block,
                    _ => around.fragment,
                }),
            scroll_owner: around.scroll_owner,
            content: around.content,
            flex_or_grid_item: parent.is_some_and(lays_out_items),
            atomic: parent.is_some_and(lays_out_items)
                && node
                    .parent
                    .is_some_and(|parent| self.tree[parent].escapes.floating),
        };
        let emission = &node.emission;
        let moved = origin != emission.origin;
        let reached = emission.reached;
        let sticky = node.style.position == taffy::Position::Sticky;
        let old = emission.context;
        let deep = around.deep || old.is_some_and(|old| old.scroll_owner != context.scroll_owner);
        let same_context = old.is_some_and(|old| {
            Context {
                content: if sticky { old.content } else { context.content },
                ..old
            } == context
        });
        let outdated = emission.outdated
            || emission.recolored
            || old.is_none_or(|old| {
                old.flex_or_grid_item != context.flex_or_grid_item || old.atomic != context.atomic
            });
        let stale = emission.stale
            || outdated && !emission.recolored
            // Their art is drawn at an absolute position.
            || moved && matches!(node.content, Content::Control(_))
            || emission.recolored
                && (moved
                    || reached
                    || deep
                    || !same_context
                    || !matches!(node.content, Content::Container));
        let recolored = emission.recolored && !stale;
        if let Some(fragment) = emission.fragment
            && !(stale || emission.touched || moved || deep)
            && same_context
        {
            self.tree[id].emission.pass = self.out.pass;
            return fragment;
        }
        let partial = !(stale || moved || deep) && same_context;
        let fragment = match emission.fragment {
            Some(fragment) => fragment,
            None => self.out.ids.next(node.owner, node.kind),
        };
        let old = std::mem::replace(
            &mut self.tree[id].emission,
            crate::tree::Emission {
                fragment: Some(fragment),
                context: Some(context),
                origin,
                pass: self.out.pass,
                ..Default::default()
            },
        );
        if stale || moved || !same_context || sticky || reached {
            let new = match (stale, outdated) {
                (false, _) => New::Place,
                (true, false) => New::Layout,
                (true, true) => New::All,
            };
            self.emit_box(id, fragment, origin, context, new);
        } else if recolored {
            self.recolor_box(id, fragment, origin, context);
        }
        let below = partial.then_some(old.below);
        self.emit_children(id, fragment, origin, context.scroll_owner, deep, below);
        fragment
    }

    fn emit_children(
        &mut self,
        id: Id,
        fragment: FragmentId,
        origin: Point,
        scroll_owner: NodeId,
        deep: bool,
        below: Option<Ids>,
    ) {
        let data = &self.fragments.nodes[&fragment];
        let node = &self.tree[id];
        let content = match (&node.content, node.emission.context) {
            // Sticky cells and rows stay in the table.
            (Content::Part(_), Some(context)) => context.content,
            _ => inset(
                inset(data.border_box, edges(node.layout.border)),
                edges(node.layout.padding),
            ),
        };
        let around = Around {
            fragment: Some(fragment),
            origin,
            content,
            scroll_owner: data
                .scroll
                .as_deref()
                .filter(|scroll| scroll.scroll_x || scroll.scroll_y)
                .map_or(scroll_owner, |scroll| scroll.owner),
            deep,
        };
        let mut children = Vec::new();
        if let Some(stack) = &self.tree[id].stack {
            // The table contains the rows in a row group.
            let block = match self.tree[id].content {
                Content::Part(_) => data.containing_block.unwrap_or(fragment),
                _ => fragment,
            };
            // The segments' items keep their places in their groups, so only
            // the segments that changed are gone into.
            let all = self.tree.split_children(id).0.iter().chain(&stack.top);
            let all: Ids = all.copied().collect();
            let changed = below.map(|below| {
                // It can still name a segment that is gone.
                let is_below = |&child: &Id| {
                    let boxes = &self.tree.boxes;
                    boxes.get(child).is_some() && boxes.layout_parent(child) == Some(id)
                };
                below.into_iter().filter(is_below).collect::<Ids>()
            });
            for &item in changed.as_ref().unwrap_or(&all) {
                match self.tree[item].content {
                    Content::Segment(_) => {
                        self.visit_group(item, around, block);
                    }
                    Content::Inline(_) => self.visit_lines(item, around, &mut Vec::new()),
                    _ => {
                        self.visit(item, around);
                    }
                }
            }
            for item in all {
                match &self.tree[item].content {
                    Content::Inline(inline) => children.extend(&inline.tops),
                    _ => children.extend(self.tree[item].emission.fragment),
                }
            }
            if *self.fragments.nodes[&fragment].children != *children {
                self.fragments
                    .nodes
                    .get_mut(&fragment)
                    .expect("visited parent")
                    .children = children.into_boxed_slice();
            }
            self.visit_hoisted(id, origin);
            return;
        }
        let partial = below.is_some();
        let visits = below.unwrap_or_else(|| Ids::from_slice(&self.tree[id].children));
        for &child in &visits {
            if matches!(self.tree[child].content, Content::Inline(_)) {
                self.visit_lines(child, around, &mut children);
            } else {
                children.push(self.visit(child, around));
            }
        }
        if partial && !visits.is_empty() {
            children.clear();
            for &child in &self.tree[id].children {
                match &self.tree[child].content {
                    Content::Inline(inline) => children.extend(&inline.tops),
                    _ => children.extend(self.tree[child].emission.fragment),
                }
            }
        }
        if (!partial || !visits.is_empty())
            && *self.fragments.nodes[&fragment].children != *children
        {
            self.fragments
                .nodes
                .get_mut(&fragment)
                .expect("visited parent")
                .children = children.into_boxed_slice();
        }
        self.visit_hoisted(id, origin);
    }

    /// Visits the boxes placed from `id`, at `origin`, that sit below one the
    /// walk passed over.
    fn visit_hoisted(&mut self, id: Id, origin: Point) {
        for index in 0..self.tree[id].hoisted.len() {
            let child = self.tree[id].hoisted[index];
            let Some(node) = self.tree.boxes.get(child) else {
                continue;
            };
            if node.containing == Some(id)
                && node.emission.pass != self.out.pass
                && let Some(context) = node.emission.context
            {
                self.visit(
                    child,
                    Around {
                        fragment: context.parent,
                        origin,
                        content: context.content,
                        scroll_owner: context.scroll_owner,
                        deep: false,
                    },
                );
            }
        }
    }

    /// Visits a segment, whose group fragment places its items, and returns
    /// the group. `block` is the fragment that contains them.
    fn visit_group(&mut self, id: Id, around: Around, block: FragmentId) -> FragmentId {
        self.tree.counts.boxes_visited += 1;
        let parent = around.fragment.expect("a fragment around a segment");
        let node = &self.tree[id];
        let owner = node.owner;
        let layout = node.layout;
        let rect = Rect {
            origin: Point {
                x: around.origin.x + layout.location.x,
                y: around.origin.y + layout.location.y,
            },
            size: Size {
                width: layout.size.width,
                height: layout.size.height,
            },
        };
        let ink = match &node.content {
            Content::Segment(data) => data.ink.flatten().filter(|_| node.emission.late),
            _ => None,
        };
        let old = std::mem::take(&mut self.tree[id].emission);
        let fragment = match old.fragment {
            Some(fragment) => fragment,
            None => self.out.ids.next(owner, FragmentKind::Group),
        };
        match self.fragments.nodes.get(&fragment) {
            Some(group) if group.border_box == rect && group.parent == Some(parent) => {}
            Some(group) => {
                if group.border_box.origin.x != rect.origin.x {
                    self.out.shifted.push(fragment);
                }
                self.out.moved = true;
                let group = self.fragments.nodes.get_mut(&fragment).expect("a group");
                group.border_box = rect;
                group.parent = Some(parent);
                group.containing_block = Some(block);
            }
            None => {
                let mut group = simple_fragment(
                    fragment,
                    owner,
                    FragmentKind::Group,
                    parent,
                    rect,
                    0.0,
                    Arc::clone(&self.empty_paint),
                );
                group.containing_block = Some(block);
                group.first_baseline = None;
                group.last_baseline = None;
                self.insert(group);
            }
        }
        if let Some(ink) = ink {
            self.leave_for_later(id, fragment, ink);
            self.tree[id].emission = crate::tree::Emission {
                fragment: Some(fragment),
                pass: self.out.pass,
                late: true,
                ..Default::default()
            };
            return fragment;
        }
        let every = around.deep || old.fragment.is_none() || old.stale;
        let visits = if every {
            Ids::from_slice(&self.tree[id].children)
        } else {
            old.below
        };
        let inner = Around {
            fragment: Some(fragment),
            origin: Point::default(),
            // Sticky boxes, which take this, never sit in a segment.
            content: Rect::default(),
            ..around
        };
        let mut lines = Vec::new();
        for &child in &visits {
            match self.tree[child].content {
                Content::Segment(_) => {
                    self.visit_group(child, inner, block);
                }
                Content::Inline(_) => self.visit_lines(child, inner, &mut lines),
                _ => {
                    self.visit(child, inner);
                }
            }
        }
        if !visits.is_empty() {
            let mut children = Vec::new();
            for &child in &self.tree[id].children {
                match &self.tree[child].content {
                    Content::Inline(inline) => children.extend(&inline.tops),
                    _ => children.extend(self.tree[child].emission.fragment),
                }
            }
            let group = &self.fragments.nodes[&fragment];
            if *group.children != *children || matches!(group.content, FragmentContent::Late) {
                let group = self.fragments.nodes.get_mut(&fragment).expect("a group");
                group.children = children.into_boxed_slice();
                group.content = FragmentContent::None;
                self.out.late.remove(fragment);
            }
            // The ink is in the group's own space, so a group that only
            // moves keeps it.
            let ink = self.out.ink.group(&self.fragments.nodes, fragment);
            if self.fragments.nodes[&fragment].ink_overflow() != ink {
                self.fragments
                    .nodes
                    .get_mut(&fragment)
                    .expect("a group")
                    .set_ink_overflow(ink);
            }
        }
        self.tree[id].emission = crate::tree::Emission {
            fragment: Some(fragment),
            context: Some(Context {
                parent: Some(parent),
                containing: Some(block),
                scroll_owner: around.scroll_owner,
                content: Rect::default(),
                flex_or_grid_item: false,
                atomic: false,
            }),
            origin: rect.origin,
            pass: self.out.pass,
            ..Default::default()
        };
        fragment
    }

    /// Has the group of a segment stand for what is in it, which paints in `ink`.
    fn leave_for_later(&mut self, segment: Id, group: FragmentId, ink: Rect) {
        self.out.late.insert(group, segment);
        let known = &self.fragments.nodes[&group];
        if !matches!(known.content, FragmentContent::Late)
            || known.ink_overflow() != Some(ink)
            || !known.children.is_empty()
        {
            let group = self.fragments.nodes.get_mut(&group).expect("a group");
            group.content = FragmentContent::Late;
            group.children = Box::default();
            group.set_ink_overflow(Some(ink));
        }
    }

    /// The root or body element that gives the viewport its background, and
    /// the paint values to take it from.
    fn propagated_background(&mut self, root: Id) -> Option<(Id, PaintValues)> {
        let element = self.tree[root].children.first().copied()?;
        let contained = |css: &crate::Css| {
            crate::css::effective_contain(css).intersects(
                Contain::PAINT
                    | Contain::LAYOUT
                    | Contain::STYLE
                    | Contain::SIZE
                    | Contain::INLINE_SIZE,
            )
        };
        let none = paint::BoxSizes::default();
        let css = self.tree[element].css.clone()?;
        let style = paint::project(&css, self.resources, self.images, none, Default::default());
        if style.art.background_color.alpha != 0.0
            || css
                .get_background()
                .background_image
                .0
                .iter()
                .any(|image| !matches!(image, style::values::computed::Image::None))
        {
            return Some((element, style));
        }
        // Containment keeps the background of the body from the viewport, but
        // not that of the root element.
        if contained(&css) || self.document.html_element(self.tree[element].owner) != Some("html") {
            return None;
        }
        let body =
            self.tree[element].children.iter().copied().find(|&child| {
                self.document.html_element(self.tree[child].owner) == Some("body")
            })?;
        let css = self.tree[body].css.clone()?;
        (!contained(&css)).then(|| {
            (
                body,
                paint::project(&css, self.resources, self.images, none, Default::default()),
            )
        })
    }

    /// The paint values of the viewport's own fragment.
    fn canvas(&mut self, root: Id) -> PaintValues {
        let mut canvas = PaintValues::default();
        let source = self.propagated_background(root);
        let element = source.as_ref().map(|source| source.0);
        if element != self.out.propagation {
            for id in [element, self.out.propagation].into_iter().flatten() {
                if self.tree.boxes.get(id).is_some() {
                    self.tree.boxes.mark_stale(id);
                }
            }
            self.out.propagation = element;
        }
        if let Some((_, source)) = source {
            canvas.art.background_color = source.art.background_color;
            canvas.box_paint.backgrounds = source.box_paint.backgrounds;
        }
        canvas
    }

    fn edit_rectangle(
        &mut self,
        owner: NodeId,
        parent: FragmentId,
        rect: Rect,
        color: PaintColor,
        inactive_color: Option<PaintColor>,
        css: &crate::Css,
    ) -> FragmentId {
        let id = self.out.ids.next(owner, FragmentKind::Line);
        let fragment = self.edit_fragment((id, owner), parent, rect, color, inactive_color, css);
        self.insert(fragment);
        id
    }

    fn edit_fragment(
        &self,
        (id, owner): (FragmentId, NodeId),
        parent: FragmentId,
        rect: Rect,
        color: PaintColor,
        inactive_color: Option<PaintColor>,
        css: &crate::Css,
    ) -> Fragment {
        let mut values = paint::text(css);
        values.art.inactive_selection_color = inactive_color;
        values.interaction.pointer_events = PointerEvents::None;
        let mut fragment = simple_fragment(
            id,
            owner,
            FragmentKind::Line,
            parent,
            rect,
            0.0,
            Arc::new(values),
        );
        fragment.content = FragmentContent::EditingRect(color);
        fragment.first_baseline = None;
        fragment.last_baseline = None;
        fragment
    }
}

fn lays_out_items(fragment: &Fragment) -> bool {
    use vellium_types::fragment::DisplayKind as Display;
    matches!(
        fragment.style.stacking.display,
        Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
    )
}

/// Transforms do not apply to an inline box.
pub(crate) fn untransformed(properties: &mut PropertyValues) {
    properties.transform = Default::default();
    properties.perspective = None;
    properties.preserve_3d = false;
}

pub(crate) fn simple_fragment(
    id: FragmentId,
    owner: NodeId,
    kind: FragmentKind,
    parent: FragmentId,
    rect: Rect,
    baseline: f32,
    paint: Arc<PaintValues>,
) -> Fragment {
    Fragment {
        id,
        owner,
        kind,
        parent: Some(parent),
        containing_block: Some(parent),
        children: Box::default(),
        border_box: rect,
        border: Edges::default(),
        padding: Edges::default(),
        margin: Edges::default(),
        first_baseline: Some(baseline),
        last_baseline: Some(baseline),
        scrollable_overflow: rect,
        scroll: None,
        sticky: None,
        content: FragmentContent::None,
        style: paint,
    }
}

pub(crate) fn edges(rect: taffy::Rect<f32>) -> Edges<f32> {
    Edges {
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
        left: rect.left,
    }
}

pub(crate) fn inset(rect: Rect, edges: Edges<f32>) -> Rect {
    Rect::new(
        rect.origin.x + edges.left,
        rect.origin.y + edges.top,
        (rect.size.width - edges.left - edges.right).max(0.0),
        (rect.size.height - edges.top - edges.bottom).max(0.0),
    )
}
