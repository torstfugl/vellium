// SPDX-License-Identifier: MIT
//! Makes fragments from the laid-out box tree. The fragments of boxes that
//! neither changed nor moved are kept, so the walk goes only where layout
//! left a mark.
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::Arc,
};

use style::values::specified::box_::Contain;
use vellium_assets::{ImageCatalog, Resources};
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_types::{
    NodeId, Point, Rect, Size,
    fragment::{
        Edges, Fragment, FragmentContent, FragmentId, FragmentKind, FragmentTree, InsertionCaret,
        PaintColor, PaintValues, PointerEvents,
    },
};

use crate::{
    Id,
    boxes::Principals,
    editing, paint,
    text_flow::Flows,
    tree::{BoxNode, BoxTree, Content, Context},
};

mod boxes;
mod caret;
mod highlight;
mod lines;
mod text_line;
pub(crate) use lines::Placed;

type IdKey = (NodeId, u8);

/// Gives new fragments the ids of those they replace, in order, so that an
/// element's fragments keep theirs across updates.
#[derive(Debug, Default)]
pub(crate) struct FragmentIds {
    retired: HashMap<IdKey, VecDeque<FragmentId>>,
    last: u64,
}

impl FragmentIds {
    pub fn retire(&mut self, fragment: &Fragment) {
        self.retired
            .entry((fragment.owner, fragment.kind as u8))
            .or_default()
            .push_back(fragment.id);
    }

    fn next(&mut self, owner: NodeId, kind: FragmentKind) -> FragmentId {
        if let Some(id) = self
            .retired
            .get_mut(&(owner, kind as u8))
            .and_then(VecDeque::pop_front)
        {
            return id;
        }
        self.last = self
            .last
            .checked_add(1)
            .expect("fragment id space exhausted");
        FragmentId(self.last)
    }

    fn unclaimed(&mut self) -> Vec<FragmentId> {
        self.retired.drain().flat_map(|(_, ids)| ids).collect()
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
    made: HashSet<FragmentId>,
    removed: Vec<Arc<Fragment>>,
}

/// What the document selection added to the fragments of the paragraphs.
#[derive(Debug, Default)]
struct Marks {
    /// Paragraphs with highlighted text.
    paragraphs: Vec<Id>,
    extras: Vec<FragmentId>,
    /// The caret and the box it was added to.
    caret: Option<(FragmentId, FragmentId)>,
}

#[derive(Debug, Default)]
pub(crate) struct Changes {
    pub made: HashSet<FragmentId>,
    pub removed: Vec<Arc<Fragment>>,
}

impl Output {
    pub fn take_changes(&mut self) -> Changes {
        Changes {
            made: std::mem::take(&mut self.made),
            removed: std::mem::take(&mut self.removed),
        }
    }

    /// Forgets what a removed box put out. Its fragments stay in the tree
    /// until no new fragment takes their id.
    pub fn retire(&mut self, node: &BoxNode, tree: &FragmentTree) {
        if let Some(fragment) = node.emission.fragment.and_then(|id| tree.nodes.get(&id)) {
            self.ids.retire(fragment);
            self.anonymous.remove(&fragment.id);
        }
        match &node.content {
            Content::Inline(inline) => {
                for placed in &inline.placed {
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
                for part in &table.parts {
                    self.table_parts.remove(&part.owner);
                }
            }
            _ => {}
        }
    }

    fn forget_field(&mut self, owner: NodeId) {
        self.editing.remove(&owner);
        self.field_caret = self.field_caret.filter(|caret| caret.host != owner);
    }

    /// Takes the selection and caret back out, before the paragraphs under
    /// them can change.
    pub fn clear_marks(&mut self, boxes: &mut crate::tree::Boxes, tree: &mut FragmentTree) {
        let marks = std::mem::take(&mut self.marks);
        for id in marks.paragraphs {
            if boxes.get(id).is_some() {
                boxes.mark_stale(id);
            }
        }
        for id in marks.extras {
            if let Some(fragment) = tree.nodes.get(&id) {
                self.ids.retire(fragment);
            }
        }
        if let Some((parent, caret)) = marks.caret {
            if let Some(fragment) = tree.nodes.get(&caret) {
                self.ids.retire(fragment);
            }
            if let Some(parent) = tree.nodes.get_mut(&parent) {
                let children = std::mem::take(&mut parent.children).into_vec();
                parent.children = children.into_iter().filter(|&id| id != caret).collect();
            }
        }
        self.document_caret = None;
    }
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

pub(crate) struct Emitter<'a, 'b> {
    tree: &'a mut BoxTree<'b>,
    document: &'a Document,
    cascade: &'a Cascade<'a>,
    resources: Resources<'a>,
    images: &'a mut ImageCatalog,
    principals: &'a Principals,
    fragments: &'a mut FragmentTree,
    out: &'a mut Output,
    raster_scale: f64,
    empty_paint: Arc<PaintValues>,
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
        let dpr = f64::from(cascade.device_pixel_ratio());
        Self {
            tree,
            document,
            cascade,
            resources: cascade.resources(),
            images,
            principals,
            fragments,
            out,
            raster_scale: (dpr * 1024.0).round().max(1.0) / 1024.0,
            empty_paint: Arc::default(),
        }
    }

    /// Brings the fragments up to date with the boxes below `root`.
    pub fn emit(mut self, root: Id) {
        self.out.pass = self.out.pass.wrapping_add(1);
        self.fragments.root = self.visit(
            root,
            Around {
                fragment: None,
                origin: Point::default(),
                content: Rect::default(),
                scroll_owner: self.document.root(),
                deep: false,
            },
        );
        self.underline_composition();
        self.paint_highlights();
        self.fragments.caret = self.out.field_caret;
        self.out.document_caret = self.paint_document_caret();
        for id in self.out.ids.unclaimed() {
            self.out.made.remove(&id);
            if let Some(fragment) = self.fragments.nodes.remove(&id) {
                self.out.removed.push(fragment);
            }
        }
    }

    fn insert(&mut self, fragment: Fragment) {
        self.out.made.insert(fragment.id);
        self.fragments.nodes.insert(fragment.id, fragment);
    }

    /// Visits a box and whatever below it needs new fragments, and returns
    /// the box's fragment.
    fn visit(&mut self, id: Id, around: Around) -> FragmentId {
        self.tree.counts.boxes_visited += 1;
        let node = &self.tree[id];
        let containing = node.containing;
        let from = containing.map_or(around.origin, |block| self.tree[block].emission.origin);
        let origin = Point {
            x: from.x + node.layout.location.x,
            y: from.y + node.layout.location.y,
        };
        let context = Context {
            parent: around.fragment,
            containing: containing
                .and_then(|block| self.tree[block].emission.fragment)
                .or(around.fragment),
            scroll_owner: around.scroll_owner,
            content: around.content,
            flex_or_grid_item: around
                .fragment
                // A line has no fragment yet while its boxes are visited.
                .and_then(|parent| self.fragments.nodes.get(&parent))
                .is_some_and(lays_out_items),
        };
        let emission = &node.emission;
        let moved = origin != emission.origin;
        let sticky = node.style.position == taffy::Position::Sticky;
        let old = emission.context;
        let deep = around.deep || old.is_some_and(|old| old.scroll_owner != context.scroll_owner);
        let same_context = old.is_some_and(|old| {
            Context {
                content: if sticky { old.content } else { context.content },
                ..old
            } == context
        });
        let stale = emission.stale
            || old.is_none_or(|old| old.flex_or_grid_item != context.flex_or_grid_item)
            // Their art is drawn at an absolute position.
            || moved && matches!(node.content, Content::Control(_));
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
        if stale || moved || !same_context || sticky {
            self.emit_box(id, fragment, origin, context, stale);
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
        below: Option<Vec<Id>>,
    ) {
        let data = &self.fragments.nodes[&fragment];
        let layout = &self.tree[id].layout;
        let around = Around {
            fragment: Some(fragment),
            origin,
            content: inset(
                inset(data.border_box, edges(layout.border)),
                edges(layout.padding),
            ),
            scroll_owner: data
                .scroll
                .as_deref()
                .filter(|scroll| scroll.scroll_x || scroll.scroll_y)
                .map_or(scroll_owner, |scroll| scroll.owner),
            deep,
        };
        let mut children = Vec::new();
        let partial = below.is_some();
        let visits = below.unwrap_or_else(|| self.tree[id].children.clone());
        let stacked = self.tree[id].stack.is_some();
        for &child in &visits {
            let mut around = around;
            if stacked {
                let offset = self.tree.boxes.segment_offset(child);
                around.origin.x += offset.x;
                around.origin.y += offset.y;
            }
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
        // A box placed from here can sit below one the walk passed over.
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

    /// The root or body element that gives the viewport its background, and
    /// the paint values to take it from.
    fn propagated_background(&mut self, root: Id) -> Option<(Id, PaintValues)> {
        let element = self.tree[root].children.first().copied()?;
        let contained = |css: &crate::Css| {
            css.get_contain().intersects(
                Contain::PAINT
                    | Contain::LAYOUT
                    | Contain::STYLE
                    | Contain::SIZE
                    | Contain::INLINE_SIZE,
            )
        };
        let none = Size::default();
        let css = self.tree[element].css.clone()?;
        if contained(&css) {
            return None;
        }
        let style = paint::project(&css, self.resources, self.images, none, none, none);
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
        if self.document.html_element(self.tree[element].owner) != Some("html") {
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
                paint::project(&css, self.resources, self.images, none, none, none),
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
        let fragment = self.edit_fragment(owner, parent, rect, color, inactive_color, css);
        let id = fragment.id;
        self.insert(fragment);
        id
    }

    fn edit_fragment(
        &mut self,
        owner: NodeId,
        parent: FragmentId,
        rect: Rect,
        color: PaintColor,
        inactive_color: Option<PaintColor>,
        css: &crate::Css,
    ) -> Fragment {
        let id = self.out.ids.next(owner, FragmentKind::Line);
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

fn simple_fragment(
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

fn edges(rect: taffy::Rect<f32>) -> Edges<f32> {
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
// Keep layout and range geometry fractional. Horizontal text masks use the
// nearest quarter device pixel on the baseline and an integer cross-axis
// pixel. Bias a converted CSS coordinate only when it falls just below the
// raster bin boundary after narrowing to f32.
fn glyph_x(scale: f64, x: f32) -> f32 {
    to_css(scale, (f64::from(x) * scale * 4.0 + 0.5).floor() / 4.0)
}

fn glyph_y(scale: f64, y: f32) -> f32 {
    to_css(scale, (f64::from(y) * scale + 0.5).floor())
}

fn to_css(scale: f64, device: f64) -> f32 {
    let css = (device / scale) as f32;
    if f64::from(css) * scale < device {
        css.next_up()
    } else {
        css
    }
}

#[cfg(test)]
mod tests {
    use vellium_types::render::{FontInstanceId, GlyphKey};

    use super::*;

    #[test]
    fn snaps_glyphs_to_device_samples_at_fractional_dpr_and_negative_positions() {
        let dpr = 1.333;
        let scale = (dpr * 1024.0_f64).round() / 1024.0;
        let glyph_origin = |scale, x, y| Point {
            x: glyph_x(scale, x),
            y: glyph_y(scale, y),
        };
        let glyph = glyph_origin(scale, -1.15, 12.4);
        let key = GlyphKey::for_position(FontInstanceId(1), 0, glyph, dpr);
        assert_eq!(key.phase, [2, 0]);
        assert_eq!(key.device_origin(glyph), [-2.0, 17.0]);

        let glyph = glyph_origin(1.0, 10.9, -0.55);
        let key = GlyphKey::for_position(FontInstanceId(1), 0, glyph, 1.0);
        assert_eq!(key.phase, [0, 0]);
        assert_eq!(key.device_origin(glyph), [11.0, -1.0]);
    }
}
