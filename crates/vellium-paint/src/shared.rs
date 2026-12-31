// SPDX-License-Identifier: MIT
//! Resolve the engine snapshot into the inputs used by display-list construction.

use std::{cell::RefCell, sync::Arc};

use kurbo::Shape;
use rustc_hash::{FxHashMap, FxHashSet};
use vellium_types::{
    DocumentId, NodeId, Point, Rect, Size,
    fragment::{self as css, FragmentId},
    host::ListenerFlags,
    render::{GlyphKey, GlyphReach, PaintError, ResourceSender, ResourceSeq},
};

use crate::{
    BorderSide, BorderStyle, ClipShape, ColorSpace, FillRule, Filter, Frame, HitTestTree,
    PaintColor, PathPaint, PropertyTrees, RoundedRect, Shadow, input,
    properties::{IDENTITY, multiply, translation},
};

pub fn build_frame(
    fragments: &css::FragmentTree,
    mirror: &dyn css::MirrorRead,
    resource_updates: ResourceSeq,
    dpr: f64,
) -> Result<Frame, PaintError> {
    build_frame_for_document(DocumentId::ROOT, fragments, mirror, resource_updates, dpr)
}

pub fn build_frame_for_document(
    document: DocumentId,
    fragments: &css::FragmentTree,
    mirror: &dyn css::MirrorRead,
    resource_updates: ResourceSeq,
    dpr: f64,
) -> Result<Frame, PaintError> {
    build_window_frame(
        document,
        fragments,
        mirror,
        resource_updates,
        dpr,
        Default::default(),
        SelectionPaint {
            focus: vellium_types::render::FrameFocus {
                active_document: document,
                window_active: true,
            },
            caret_visible: true,
        },
    )
}

#[derive(Clone, Copy, Debug)]
pub struct SelectionPaint {
    pub focus: vellium_types::render::FrameFocus,
    pub caret_visible: bool,
}

pub fn build_window_frame(
    document: DocumentId,
    fragments: &css::FragmentTree,
    mirror: &dyn css::MirrorRead,
    resource_updates: ResourceSeq,
    dpr: f64,
    documents: vellium_types::render::WindowDocuments<'_>,
    selection: SelectionPaint,
) -> Result<Frame, PaintError> {
    build_window_frame_with_overlays(
        document,
        fragments,
        mirror,
        resource_updates,
        dpr,
        documents,
        selection,
        vellium_types::render::DebugOverlays::NONE,
        &mut ProjectionCache::default(),
    )
}

/// [`build_window_frame`] that also builds the `layout` and `layout-all`
/// developer overlays named by `overlays` into [`Frame::overlay_items`], and
/// takes what did not change since the last frame from `cache`.
#[allow(clippy::too_many_arguments)]
pub fn build_window_frame_with_overlays(
    document: DocumentId,
    fragments: &css::FragmentTree,
    mirror: &dyn css::MirrorRead,
    resource_updates: ResourceSeq,
    dpr: f64,
    documents: vellium_types::render::WindowDocuments<'_>,
    selection: SelectionPaint,
    overlays: vellium_types::render::DebugOverlays,
    cache: &mut ProjectionCache,
) -> Result<Frame, PaintError> {
    let focus = selection.focus;
    let active = |id| focus.window_active && id == focus.active_document;
    let caret = selection.caret_visible;
    let children = documents.children;
    for child in children {
        cache.open(child.id, child.fragments, dpr, active(child.id), caret);
    }
    let changed = cache.open(document, fragments, dpr, active(document), caret);
    if let Some(menu) = documents.menu {
        cache.open(menu.id, menu.fragments, dpr, active(menu.id), caret);
    }
    let last = cache.last.take().filter(|last| {
        children.is_empty()
            && documents.menu.is_none()
            && overlays.is_empty()
            && last.walk.document == document
            && last.walk.ahead == cache.ahead
    });
    let event_paths = fragments.nodes.event_paths;
    let repainted = last.and_then(|mut last| {
        let (frame, counts) = last.walk.repaint(
            &last.frame,
            changed.as_ref(),
            &mut cache.source(document, fragments, mirror),
            (
                &Mirror::new(mirror),
                event_paths.is_some() && event_paths == last.event_paths,
            ),
            resource_updates,
        )?;
        Some((Frame { focus, ..frame }, counts, Some(last.walk)))
    });
    let (mut frame, counts, walk) = if let Some(repainted) = repainted {
        repainted
    } else {
        let cache = &*cache;
        crate::build_resolved_documents(
            cache.source(document, fragments, mirror),
            &Mirror::new(mirror),
            resource_updates,
            children
                .iter()
                .map(|child| {
                    (
                        child.owner,
                        (
                            cache.source(child.id, child.fragments, child.mirror),
                            Mirror::new(child.mirror),
                        ),
                    )
                })
                .collect(),
            documents.menu.map(|menu| {
                (
                    cache.source(menu.id, menu.fragments, menu.mirror),
                    Mirror::new(menu.mirror),
                    menu.app_viewport,
                )
            }),
            crate::frame::FrameSettings {
                focus,
                overlays,
                ahead: cache.ahead.clone(),
            },
        )?
    };
    cache.finish_frame(counts);
    if let Some(walk) = &walk {
        cache.forget_far(document, walk);
    }
    cache.last = walk.map(|walk| Last {
        walk,
        frame: frame.clone(),
        event_paths,
    });
    frame.hit_test.active_menu = documents.menu.filter(|m| m.active).map(|m| m.id);
    frame.ime_area = window_ime_area(document, fragments, documents, focus, &frame.hit_test);
    Ok(frame)
}

/// The editing geometry of the focused document, with the document it is in.
pub fn window_ime_area(
    document: DocumentId,
    fragments: &css::FragmentTree,
    documents: vellium_types::render::WindowDocuments<'_>,
    focus: vellium_types::render::FrameFocus,
    hit_test: &HitTestTree,
) -> Option<(DocumentId, Rect)> {
    let active = |id| focus.window_active && id == focus.active_document;
    if active(document) {
        fragments.ime_area.map(|area| (document, area))
    } else {
        documents
            .children
            .iter()
            .find(|child| active(child.id) && hit_test.document_spaces.contains_key(&child.id))
            .and_then(|child| Some((child.id, child.fragments.ime_area?)))
    }
}

pub fn build_hit_test(
    fragments: &css::FragmentTree,
    mirror: &dyn css::MirrorRead,
    dpr: f64,
) -> Result<(HitTestTree, PropertyTrees), PaintError> {
    build_hit_test_for_document(DocumentId::ROOT, fragments, mirror, dpr)
}

pub fn build_hit_test_for_document(
    document: DocumentId,
    fragments: &css::FragmentTree,
    mirror: &dyn css::MirrorRead,
    dpr: f64,
) -> Result<(HitTestTree, PropertyTrees), PaintError> {
    let mut cache = ProjectionCache::default();
    cache.open(document, fragments, dpr, true, true);
    crate::build_resolved_hit_test(
        cache.source(document, fragments, mirror),
        &Mirror::new(mirror),
        None,
    )
}

/// The hit regions of a document that a view at the offsets of `ahead` can
/// reach, as [`build_hit_test_for_document`] gives them where they are. Its
/// property trees tell with [`PropertyTrees::covers_travel`] whether they
/// still serve other offsets. It keeps no projections, so that a scroll
/// through the document leaves nothing held.
pub fn build_culled_hit_test(
    document: DocumentId,
    fragments: &css::FragmentTree,
    mirror: &dyn css::MirrorRead,
    dpr: f64,
    ahead: std::collections::BTreeMap<vellium_types::DocumentNode, crate::ScrollAhead>,
) -> Result<(HitTestTree, PropertyTrees), PaintError> {
    let mut cache = ProjectionCache::default();
    cache.open(document, fragments, dpr, true, true);
    crate::build_resolved_hit_test(
        cache.source(document, fragments, mirror),
        &Mirror::new(mirror),
        Some(ahead),
    )
}

pub(crate) struct Mirror<'a> {
    inner: &'a dyn css::MirrorRead,
    /// The listeners on each event path looked up so far.
    paths: RefCell<FxHashMap<NodeId, ListenerFlags>>,
}

impl<'a> Mirror<'a> {
    pub(crate) fn new(inner: &'a dyn css::MirrorRead) -> Self {
        Self {
            inner,
            paths: RefCell::default(),
        }
    }
}

impl input::MirrorRead for Mirror<'_> {
    fn document_element(&self) -> Option<NodeId> {
        let mut child = self.inner.node(self.inner.document())?.links.first;
        while let Some(id) = child {
            let node = self.inner.node(id)?;
            if node.kind == css::NodeKind::Element {
                return Some(id);
            }
            child = node.links.next;
        }
        None
    }

    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.inner.event_parent(id)
    }

    fn is_element(&self, id: NodeId) -> bool {
        self.inner.kind(id) == Some(css::NodeKind::Element)
    }

    fn path_listeners(&self, id: NodeId) -> ListenerFlags {
        let mut path = Vec::new();
        let mut next = Some(id);
        let mut flags = self.listeners(NodeId::NONE);
        while let Some(id) = next.filter(|id| !id.is_none()) {
            if let Some(known) = self.paths.borrow().get(&id) {
                flags = *known;
                break;
            }
            path.push(id);
            next = self.parent(id);
        }
        let mut paths = self.paths.borrow_mut();
        for id in path.into_iter().rev() {
            flags = crate::hit::union(flags, self.listeners(id));
            paths.insert(id, flags);
        }
        flags
    }

    fn is_hovered(&self, id: NodeId) -> bool {
        self.inner.node(id).is_some_and(|node| {
            node.kind == css::NodeKind::Element
                && node.state.bits() & vellium_types::journal::ElementState::HOVER.bits() != 0
        })
    }

    fn listeners(&self, id: NodeId) -> ListenerFlags {
        if id.is_none() {
            self.inner.window_listeners()
        } else {
            self.inner.node_listeners(id)
        }
    }
}

/// The paint inputs of the last frame, by document. A fragment that layout
/// left alone keeps its input, so a frame resolves only what changed, and only
/// once paint reads it.
#[derive(Debug, Default)]
pub struct ProjectionCache {
    documents: FxHashMap<DocumentId, RefCell<Projected>>,
    /// The groups the frame being built found changed below them.
    invalidated: u64,
    counts: crate::PaintCounts,
    /// Whether to count the groups each frame invalidates, which walks
    /// up from each change.
    counting: bool,
    ahead: std::collections::BTreeMap<vellium_types::DocumentNode, crate::ScrollAhead>,
    last: Option<Last>,
    /// Knows how far glyphs reach. Text gets a wide margin without it.
    resources: Option<ResourceSender>,
}

/// How many paint inputs a document keeps besides twice what its last frame had.
/// The pages of the unit tests are small.
const FAR_KEPT: usize = if cfg!(test) { 32 } else { 4096 };

/// The last frame, if a later one can start from it.
#[derive(Debug)]
struct Last {
    walk: crate::retained::Walk,
    frame: Frame,
    event_paths: Option<u64>,
}

#[derive(Debug)]
struct Projected {
    dpr: f64,
    active: bool,
    /// The change of the tree that `sources` and `nodes` are up to date with.
    seen: css::FragmentsSeen,
    /// Each fragment as projected, with the origin of its space then.
    sources: FxHashMap<FragmentId, (Arc<css::Fragment>, Point)>,
    nodes: FxHashMap<FragmentId, Arc<input::Fragment>>,
    /// The caret that the frame leaves out.
    hidden_caret: Option<FragmentId>,
    used: bool,
    /// Fragments projected since the last frame finished.
    projected: u64,
}

impl ProjectionCache {
    /// A cache for documents that send the bitmaps of their glyphs through
    /// `resources` before they are painted.
    pub fn with_resources(resources: ResourceSender) -> Self {
        Self {
            resources: Some(resources),
            ..Self::default()
        }
    }

    /// What the last frame built with this cache did.
    pub fn counts(&self) -> crate::PaintCounts {
        self.counts
    }

    #[cfg(test)]
    pub(crate) fn kept_inputs(&mut self) -> usize {
        let kept = |cached: &mut RefCell<Projected>| cached.get_mut().nodes.len();
        self.documents.values_mut().map(kept).sum()
    }

    /// Counts the groups each frame invalidates, which [`Self::counts`]
    /// leaves at zero otherwise.
    pub fn count_groups(&mut self) {
        self.counting = true;
    }

    /// Where the compositor has scrolled ahead of the documents, which the
    /// next frame culls around.
    pub fn scroll_ahead(
        &mut self,
        ahead: std::collections::BTreeMap<vellium_types::DocumentNode, crate::ScrollAhead>,
    ) {
        self.ahead = ahead;
    }

    /// Readies `document` for a frame, dropping the inputs of fragments that
    /// layout removed or that the caret draws anew. Returns the fragments
    /// that can differ from the last frame's, or `None` if any can.
    fn open(
        &mut self,
        document: DocumentId,
        tree: &css::FragmentTree,
        dpr: f64,
        active: bool,
        caret_visible: bool,
    ) -> Option<FxHashSet<FragmentId>> {
        let cached = self.documents.remove(&document).map(RefCell::into_inner);
        let mut cached = cached
            .filter(|cached| cached.dpr == dpr && cached.active == active)
            .unwrap_or_else(|| Projected {
                dpr,
                active,
                seen: css::FragmentsSeen::default(),
                sources: FxHashMap::default(),
                nodes: FxHashMap::default(),
                hidden_caret: None,
                used: true,
                projected: 0,
            });
        let mut changed = tree
            .nodes
            .changes_since(cached.seen)
            .map(|changes| changes.iter().copied().collect::<FxHashSet<_>>());
        if let Some(changes) = &changed {
            if self.counting {
                self.invalidated += invalid_groups(tree, &cached.sources, changes);
            }
            for id in changes {
                if !tree.nodes.contains_key(id) {
                    cached.sources.remove(id);
                    cached.nodes.remove(id);
                }
            }
        } else {
            if self.counting {
                self.invalidated += tree
                    .nodes
                    .iter_shared()
                    .filter(|(_, fragment)| fragment.kind == css::FragmentKind::Group)
                    .count() as u64;
            }
            if cached.sources.len() > tree.nodes.len() {
                cached.sources.retain(|id, _| tree.nodes.contains_key(id));
                cached.nodes.retain(|id, _| tree.nodes.contains_key(id));
            }
        }
        cached.seen = tree.nodes.seen();
        // The fragment drawn without its caret last frame, and the one drawn
        // without it now, are drawn anew.
        let hidden = tree
            .caret
            .filter(|_| !(active && caret_visible))
            .map(|caret| caret.fragment);
        for id in cached.hidden_caret.into_iter().chain(hidden) {
            cached.sources.remove(&id);
            if let Some(changed) = &mut changed {
                changed.insert(id);
            }
        }
        cached.hidden_caret = hidden;
        cached.used = true;
        self.documents.insert(document, RefCell::new(cached));
        changed
    }

    /// Where paint reads `document`, which [`Self::open`] readied.
    fn source<'a>(
        &'a self,
        document: DocumentId,
        tree: &'a css::FragmentTree,
        mirror: &'a dyn css::MirrorRead,
    ) -> Lazy<'a> {
        Lazy {
            document,
            cached: self.documents[&document].borrow_mut(),
            tree,
            mirror,
            resources: self.resources.as_ref(),
        }
    }

    /// Drops the inputs of fragments that the last frame of a document has left
    /// out, once there are many. A scroll through a long page leaves those of
    /// all that was on the way.
    fn forget_far(&mut self, document: DocumentId, walk: &crate::retained::Walk) {
        let Some(cached) = self.documents.get_mut(&document) else {
            return;
        };
        let cached = cached.get_mut();
        let used = walk.fragments.len() + walk.skipped.len();
        if cached.nodes.len() <= FAR_KEPT + 2 * used {
            return;
        }
        let used: FxHashSet<_> = (walk.fragments.iter().map(|paint| paint.id))
            .chain(walk.skipped.iter().map(|skipped| skipped.id))
            .collect();
        cached.sources.retain(|id, _| used.contains(id));
        cached.nodes.retain(|id, _| used.contains(id));
        cached.sources.shrink_to_fit();
        cached.nodes.shrink_to_fit();
    }

    /// Drops documents that the frame did not show, and keeps its counts.
    fn finish_frame(&mut self, counts: crate::PaintCounts) {
        let projected = self
            .documents
            .values_mut()
            .map(|cached| std::mem::take(&mut cached.get_mut().projected))
            .sum();
        self.documents
            .retain(|_, cached| std::mem::take(&mut cached.get_mut().used));
        self.counts = crate::PaintCounts {
            paint_groups_invalidated: std::mem::take(&mut self.invalidated),
            fragments_projected: projected,
            ..counts
        };
    }
}

/// The groups with a fragment below them among `changes`, whether it is
/// still there or was there before, in `sources`.
fn invalid_groups(
    tree: &css::FragmentTree,
    sources: &FxHashMap<FragmentId, (Arc<css::Fragment>, Point)>,
    changes: &FxHashSet<FragmentId>,
) -> u64 {
    let mut invalid = FxHashSet::default();
    for id in changes {
        let mut parent = tree
            .nodes
            .get(id)
            .or_else(|| sources.get(id).map(|(old, _)| &**old))
            .and_then(|fragment| fragment.parent);
        while let Some(fragment) = parent.and_then(|id| tree.nodes.get(&id)) {
            if fragment.kind == css::FragmentKind::Group && !invalid.insert(fragment.id) {
                break;
            }
            parent = fragment.parent;
        }
    }
    invalid.len() as u64
}

/// A document whose fragments are projected as paint reads them, so that
/// what paint culls is never projected.
struct Lazy<'a> {
    document: DocumentId,
    cached: std::cell::RefMut<'a, Projected>,
    tree: &'a css::FragmentTree,
    mirror: &'a dyn css::MirrorRead,
    resources: Option<&'a ResourceSender>,
}

impl crate::frame::Source for Lazy<'_> {
    fn document(&self) -> DocumentId {
        self.document
    }

    fn root(&self) -> FragmentId {
        self.tree.root
    }

    fn fragment(&mut self, id: FragmentId, origin: Point) -> Option<Arc<input::Fragment>> {
        let source = self.tree.nodes.get_shared(&id)?;
        let cached = &mut *self.cached;
        if let Some((old, at)) = cached.sources.get(&id)
            && Arc::ptr_eq(old, source)
            && *at == origin
            && let Some(fragment) = cached.nodes.get(&id)
        {
            return Some(Arc::clone(fragment));
        }
        // Text that only changed its glyphs keeps its paint values.
        let style = cached.sources.get(&id).and_then(|(old, at)| {
            let same = Arc::ptr_eq(&old.style, &source.style)
                && *at == origin
                && old.border_box == source.border_box
                && (old.border, old.padding) == (source.border, source.padding);
            same.then(|| cached.nodes.get(&id))?
        });
        let style = style.map(|old| Arc::clone(&old.style));
        let mut fragment = project(
            source,
            origin,
            (self.mirror, self.resources),
            (cached.dpr, cached.active),
            style,
        );
        if cached.hidden_caret == Some(id) {
            fragment.content = input::FragmentContent::None;
        }
        let fragment = Arc::new(fragment);
        cached.projected += 1;
        cached.sources.insert(id, (Arc::clone(source), origin));
        cached.nodes.insert(id, Arc::clone(&fragment));
        Some(fragment)
    }
}

/// Projects a fragment in the space that starts at `origin`, in the
/// document's, with the paint values it is known to have, if any.
fn project(
    fragment: &css::Fragment,
    origin: Point,
    (mirror, resources): (&dyn css::MirrorRead, Option<&ResourceSender>),
    (dpr, active): (f64, bool),
    known: Option<Arc<input::PaintValues>>,
) -> input::Fragment {
    let at = |rect: Rect| Rect {
        origin: origin.offset(rect.origin),
        size: rect.size,
    };
    let border_box = at(fragment.border_box);
    input::Fragment {
        id: fragment.id,
        owner: fragment.owner,
        kind: fragment.kind,
        parent: fragment.parent,
        containing_block: fragment.containing_block,
        children: fragment.children.clone(),
        border_box,
        ink_overflow: fragment.ink_overflow().map(|ink| Rect {
            origin: border_box.origin.offset(ink.origin),
            size: ink.size,
        }),
        padding: edges(fragment.padding),
        border: edges(fragment.border),
        margin: edges(fragment.margin),
        scroll: fragment.scroll.as_deref().map(|frame| {
            Box::new(input::ScrollFrame {
                owner: frame.owner,
                scrollport: at(frame.scrollport),
                content: at(frame.reachable()),
                offset: frame.offset,
                generation: frame.generation,
                moved: frame.moved,
                scroll_x: frame.scroll_x,
                scroll_y: frame.scroll_y,
                clip_x: frame.clip_x,
                clip_y: frame.clip_y,
                wheel_axes: fragment.style.box_paint.overflow.map(|overflow| {
                    if fragment.kind == css::FragmentKind::Viewport {
                        !matches!(overflow, css::Overflow::Hidden | css::Overflow::Clip)
                    } else {
                        matches!(overflow, css::Overflow::Auto | css::Overflow::Scroll)
                    }
                }),
            })
        }),
        sticky: fragment
            .sticky
            .as_deref()
            .map(|constraints| input::StickyConstraints {
                scroll_owner: constraints.scroll_owner,
                containing_rect: at(constraints.containing_rect),
                insets: edges(constraints.insets),
            }),
        content: content(
            fragment,
            origin,
            border_box,
            (mirror, resources),
            dpr,
            active,
        ),
        style: known.unwrap_or_else(|| Arc::new(style(fragment, border_box, active, dpr))),
    }
}

fn edges<T>(value: css::Edges<T>) -> [T; 4] {
    [value.top, value.right, value.bottom, value.left]
}

pub fn resolve_length(value: css::LengthPercentage, reference: f32) -> f32 {
    value.px + value.fraction * reference
}

pub fn resolve_position(position: css::Position2D, size: Size) -> Point {
    Point {
        x: resolve_length(position.x, size.width),
        y: resolve_length(position.y, size.height),
    }
}

fn radii(corners: [css::Position2D; 4], size: Size) -> [Size; 4] {
    corners.map(|corner| {
        let corner = resolve_position(corner, size);
        Size {
            width: corner.x,
            height: corner.y,
        }
    })
}

/// `border` is the fragment's border box in the document's space.
/// The widths of a border as it is drawn.
fn drawn_border(fragment: &css::Fragment) -> [f32; 4] {
    let mut widths = edges(fragment.border);
    if let css::FragmentContent::Legend(gap) = &fragment.content {
        widths[0] = gap.border;
    }
    widths
}

fn style(fragment: &css::Fragment, border: Rect, active: bool, dpr: f64) -> input::PaintValues {
    use css::DisplayKind as D;
    let style = &fragment.style;
    let stacking = &style.stacking;
    let box_paint = &style.box_paint;
    let art = &style.art;
    let props = &style.properties;
    let display = match stacking.display {
        D::None => input::Display::None,
        D::Inline | D::Contents => input::Display::Inline,
        D::InlineBlock | D::InlineFlex | D::InlineGrid => input::Display::InlineBlock,
        _ => input::Display::Block,
    };
    let takes_transform = display != input::Display::Inline || fragment.kind.is_replaced();
    let reference = reference_box(fragment, border, props.transform_box);
    let origin = resolve_position(props.transform_origin, reference.size);
    let transforms = !props.transform.is_empty() || !props.animations.is_empty();
    let perspective = props.perspective.map(|distance| {
        let origin = resolve_position(props.perspective_origin, border.size);
        let x = border.origin.x + origin.x;
        let y = border.origin.y + origin.y;
        let mut matrix = IDENTITY;
        matrix[2][3] = -1.0 / distance.max(1.0);
        multiply(
            multiply(translation(x, y, 0.0), matrix),
            translation(-x, -y, 0.0),
        )
    });
    input::PaintValues {
        scrollbars: box_paint.scrollbars.clone(),
        resize_grip: box_paint.resize_grip,
        display,
        position: stacking.position,
        z_index: stacking.z_index,
        inside: stacking.inside.clone(),
        floating: stacking.floating,
        flex_or_grid_item: stacking.flex_or_grid_item,
        atomic: stacking.atomic,
        top_layer: stacking.top_layer_order,
        isolation: stacking.isolation,
        will_move: props.will_change_transform && takes_transform,
        stacking_containment: stacking.containment.layout
            || stacking.containment.paint
            || props.preserve_3d
            || props.will_change_effect
            || props.will_change_context && takes_transform,
        visible: stacking.visibility == css::Visibility::Visible,
        background: color(art.background_color),
        background_propagated: box_paint.background_propagated,
        background_clip: area(box_paint.background_clip),
        background_layers: box_paint
            .backgrounds
            .iter()
            .map(|layer| background_layer(fragment, border, layer))
            .collect(),
        border_image: box_paint.border_image.clone().map(|image| {
            let border = strip(box_paint.strip, border);
            let area = crate::border_image::area(&image, border, drawn_border(fragment));
            (image, area, (1.0 / dpr) as f32)
        }),
        radii: radii(box_paint.radii, border.size),
        border: std::array::from_fn(|i| BorderSide {
            current_color: edges(box_paint.border_current_color)[i],
            ..border_side(edges(box_paint.border)[i], drawn_border(fragment)[i])
        }),
        outline: (box_paint.outline.width > 0.0).then(|| input::Outline {
            side: border_side(box_paint.outline.side, box_paint.outline.width),
            offset: box_paint.outline.offset,
            ring: box_paint.outline.ring,
        }),
        shadows: art.box_shadows.iter().copied().map(shadow).collect(),
        text_color: color(selection_color(art, art.color, active)),
        text_stroke: art.text_stroke.map(|stroke| input::TextStroke {
            width: stroke.width,
            color: color(stroke.color),
            under_fill: stroke.under_fill,
        }),
        text_shadows: art.text_shadows.iter().copied().map(shadow).collect(),
        image_sampling: match style.image_rendering {
            css::ImageRendering::Pixelated | css::ImageRendering::CrispEdges => {
                crate::SamplingMode::Nearest
            }
            css::ImageRendering::Auto
            | css::ImageRendering::Smooth
            | css::ImageRendering::HighQuality => crate::SamplingMode::Linear,
        },
        object_fit: art.object_fit,
        object_position: Point {
            x: art.object_position.x.fraction,
            y: art.object_position.y.fraction,
        },
        object_position_offset: Point {
            x: art.object_position.x.px,
            y: art.object_position.y.px,
        },
        transform: (!props.transform.is_empty())
            .then(|| resolve_transforms(&props.transform, reference.size)),
        transform_origin: if transforms {
            [
                reference.origin.x - border.origin.x + origin.x,
                reference.origin.y - border.origin.y + origin.y,
                props.transform_origin_z,
            ]
        } else {
            [0.0; 3]
        },
        transform_reference: if transforms {
            reference.size
        } else {
            Size::default()
        },
        animations: Arc::from(&*props.animations),
        perspective,
        preserve_3d: props.keeps_depth(),
        backface_hidden: props.backface_hidden && takes_transform,
        in_inline: props.in_inline,
        clip: props
            .clip
            .as_ref()
            .map(|clip| clip_shape(clip, reference_box(fragment, border, clip.reference_box))),
        clip_rect: props.clip_rect.map(|rect| Rect {
            origin: border.origin.offset(rect.origin),
            size: rect.size,
        }),
        mask: props.mask.as_ref().map(|layers| {
            let layer = |layer: &css::MaskLayer| input::MaskLayer {
                area: layer.clip.map(area),
                bounded: layer.bounded,
                compose: layer.compose,
                image: (layer.image.as_ref())
                    .map(|image| background_layer(fragment, border, image)),
            };
            layers.iter().map(layer).collect()
        }),
        opacity: props.opacity,
        filters: props.filters.iter().copied().map(filter).collect(),
        backdrop: props.backdrop_filters.iter().copied().map(filter).collect(),
        blend: props.blend,
        overscroll: box_paint.overscroll,
        pointer_events: style.interaction.pointer_events != css::PointerEvents::None,
        cursor: style.interaction.cursor,
    }
}

fn background_layer(
    fragment: &css::Fragment,
    border: Rect,
    layer: &css::BackgroundLayer,
) -> input::BackgroundLayer {
    input::BackgroundLayer {
        area: area(layer.clip),
        origin: match (layer.attachment, fragment.scroll.as_deref()) {
            (css::Attachment::Local, Some(frame)) => {
                let mut content = frame.content;
                content.origin.x += border.origin.x - fragment.border_box.origin.x;
                content.origin.y += border.origin.y - fragment.border_box.origin.y;
                let content = RoundedRect::new(content, [Size::default(); 4]);
                match layer.origin {
                    css::GeometryBox::Border => {
                        content.inset(edges(fragment.border).map(|side| -side)).rect
                    }
                    css::GeometryBox::Content => content.inset(edges(fragment.padding)).rect,
                    _ => content.rect,
                }
            }
            _ => strip(
                fragment.style.box_paint.strip,
                reference_box(fragment, border, layer.origin),
            ),
        },
        layer: layer.clone(),
    }
}

/// The place on one line of all pieces of an inline box, from that of the one
/// there.
fn strip(strip: Option<[f32; 2]>, piece: Rect) -> Rect {
    strip.map_or(piece, |[before, all]| {
        Rect::new(
            piece.origin.x - before,
            piece.origin.y,
            all,
            piece.size.height,
        )
    })
}

fn selection_color(art: &css::ArtValues, normal: css::PaintColor, active: bool) -> css::PaintColor {
    if active {
        normal
    } else {
        art.inactive_selection_color.unwrap_or(normal)
    }
}

/// A rectangle around the pixels of glyphs, in a box as large as `border`.
fn glyph_ink(glyphs: &[(GlyphKey, Point)], border: Rect, reach: Option<GlyphReach>) -> Rect {
    let margin = 4.0 * border.size.height.max(16.0);
    let wide = GlyphReach {
        left: margin,
        top: margin,
        right: margin,
        bottom: margin,
    };
    let (mut min, mut max) = match (reach, glyphs.first()) {
        (Some(_), Some(&(_, first))) => (first, first),
        _ => (
            border.origin,
            Point {
                x: border.max_x(),
                y: border.max_y(),
            },
        ),
    };
    for (_, at) in glyphs {
        min.x = min.x.min(at.x);
        min.y = min.y.min(at.y);
        max.x = max.x.max(at.x);
        max.y = max.y.max(at.y);
    }
    let reach = reach.unwrap_or(wide);
    Rect::new(
        min.x - reach.left,
        min.y - reach.top,
        max.x - min.x + reach.left + reach.right,
        max.y - min.y + reach.top + reach.bottom,
    )
}

/// `origin` is that of the fragment's space and `border` its border box, in
/// the document's.
fn content(
    fragment: &css::Fragment,
    origin: Point,
    border: Rect,
    (mirror, resources): (&dyn css::MirrorRead, Option<&ResourceSender>),
    dpr: f64,
    active: bool,
) -> input::FragmentContent {
    match &fragment.content {
        css::FragmentContent::EditingRect(fill) => input::FragmentContent::EditingRect(color(
            selection_color(&fragment.style.art, *fill, active),
        )),
        css::FragmentContent::None => input::FragmentContent::None,
        css::FragmentContent::Late => input::FragmentContent::Late,
        css::FragmentContent::Legend(gap) => input::FragmentContent::Legend(*gap),
        css::FragmentContent::Marker(marker) => {
            let on_page = |rect: Rect| Rect {
                origin: border.origin.offset(rect.origin),
                size: rect.size,
            };
            input::FragmentContent::Marker(css::ListMarker {
                bullet: marker.bullet.map(|(shape, rect)| (shape, on_page(rect))),
                area: on_page(marker.area),
            })
        }
        css::FragmentContent::Collapsed(borders) => {
            let start = border.origin;
            let borders = borders.iter().map(|border| {
                let rect = Rect {
                    origin: start.offset(border.rect.origin),
                    size: border.rect.size,
                };
                let mut sides = [BorderSide::default(); 4];
                sides[if border.vertical { 3 } else { 0 }] = BorderSide {
                    current_color: border.side.current_color,
                    ..border_side(border.side.side, border.side.width)
                };
                (rect, sides)
            });
            input::FragmentContent::Collapsed(borders.collect())
        }
        css::FragmentContent::Cells(cells) => {
            let cells = cells.iter().map(|cell| {
                let rect = Rect {
                    origin: border.origin.offset(cell.rect.origin),
                    size: cell.rect.size,
                };
                let corners = cell.radii.as_deref();
                RoundedRect::new(
                    rect,
                    corners.map_or_else(Default::default, |corners| radii(*corners, rect.size)),
                )
            });
            input::FragmentContent::Cells(cells.collect())
        }
        css::FragmentContent::Canvas { id, bitmap_size } => input::FragmentContent::Canvas {
            id: *id,
            bitmap_size: *bitmap_size,
        },
        css::FragmentContent::Image {
            key,
            intrinsic_size,
        } => input::FragmentContent::Image {
            key: *key,
            intrinsic_size: *intrinsic_size,
        },
        css::FragmentContent::Text(runs) => input::FragmentContent::Text(
            runs.iter()
                .map(|run| {
                    let units = GlyphKey::units(dpr * f64::from(run.scale));
                    let decoration = |span: &css::DecorationSpan| input::TextLine {
                        span: css::DecorationSpan {
                            x: span.x.map(|x| origin.x + x),
                            y: origin.y + span.y,
                            gaps: span
                                .gaps
                                .iter()
                                .map(|gap| gap.map(|x| origin.x + x))
                                .collect(),
                            ..*span
                        },
                        color: color(span.color),
                    };
                    let glyphs: Arc<[_]> = run
                        .glyphs
                        .iter()
                        .map(|glyph| {
                            let raw = origin.offset(glyph.position);
                            if run.scale != 1.0 {
                                // The pixels under scaled text are only
                                // known with its whole transform.
                                let id = glyph.glyph_id;
                                return (GlyphKey::at_unsnapped(run.font, id, raw, units), raw);
                            }
                            let position = GlyphKey::snap(raw, dpr);
                            let key =
                                GlyphKey::for_position(run.font, glyph.glyph_id, position, dpr);
                            (key, position)
                        })
                        .collect();
                    // Scaled text can be projected before its glyphs are made.
                    let reach = resources
                        .filter(|_| run.scale == 1.0)
                        .and_then(|resources| resources.glyph_reach(run.font));
                    let outline = run.outlines.as_ref().map(|outlines| {
                        let mut all = kurbo::BezPath::new();
                        for (outline, (_, at)) in outlines.iter().zip(&*glyphs) {
                            all.extend(path(outline, *at, false));
                        }
                        Arc::new(all)
                    });
                    input::PositionedRun {
                        ink: glyph_ink(&glyphs, border, reach),
                        outline,
                        filled: run.filled,
                        glyphs,
                        under_and_overlines: run
                            .decoration_spans
                            .iter()
                            .filter(|span| span.kind != css::DecorationKind::LineThrough)
                            .map(decoration)
                            .collect(),
                        line_through: run
                            .decoration_spans
                            .iter()
                            .filter(|span| span.kind == css::DecorationKind::LineThrough)
                            .map(decoration)
                            .collect(),
                    }
                })
                .collect(),
        ),
        css::FragmentContent::Svg(svg) => {
            let reference = reference_box(fragment, border, css::GeometryBox::Content);
            let origin = svg_paint_origin(fragment, border, mirror, reference.origin);
            let place = |local| {
                let matrix = multiply(translation(origin.x, origin.y, 0.0), local);
                (matrix != IDENTITY).then_some(matrix)
            };
            let clips = |clips: &[css::Clip]| {
                let area = Rect::new(0.0, 0.0, reference.size.width, reference.size.height);
                clips.iter().map(|clip| clip_shape(clip, area)).collect()
            };
            let mut items = Vec::with_capacity(svg.paths.len() + svg.pictures.len());
            let mut pictures = svg.pictures.iter().peekable();
            for index in 0..=svg.paths.len() {
                while let Some(picture) = pictures.next_if(|picture| picture.above <= index) {
                    items.push(input::SvgItem::Picture(input::SvgPicture {
                        key: picture.key,
                        rect: picture.rect,
                        clips: clips(&picture.clips),
                        transform: place(IDENTITY),
                        blend: picture.blend,
                    }));
                }
                let Some(svg) = svg.paths.get(index) else {
                    break;
                };
                let fill = svg.fill.as_ref();
                let stroke = svg.stroke.as_ref();
                items.push(input::SvgItem::Path(input::SvgPath {
                    paint: PathPaint {
                        path: Arc::new(path(&svg.commands, Point::default(), false)),
                        fill: fill.map(|paint| (svg_brush(paint), fill_rule(svg.fill_rule))),
                        stroke: stroke.map(|stroke| (svg_brush(&stroke.paint), svg_stroke(stroke))),
                    },
                    clips: clips(&svg.clips),
                    transform: place(svg.transform),
                }));
            }
            input::FragmentContent::Svg(items.into())
        }
    }
}

fn svg_paint_origin(
    fragment: &css::Fragment,
    border: Rect,
    mirror: &dyn css::MirrorRead,
    mut origin: Point,
) -> Point {
    let name = mirror.node(fragment.owner).and_then(|node| node.name);
    let is_svg_root = name.is_some_and(|name| {
        let matches = |atom, expected: &str| {
            mirror
                .atom(atom)
                .is_some_and(|value| value.iter().copied().eq(expected.encode_utf16()))
        };
        matches(name.local, "svg")
            && name
                .namespace
                .is_some_and(|ns| matches(ns, "http://www.w3.org/2000/svg"))
    });
    if is_svg_root {
        // Blink chooses the SVG viewport's origin in CSS pixels before applying
        // CSS transforms. Keep the content inset from that border-box origin.
        let border = border.origin;
        let inset = |edge: f32| (f64::from(edge) + 0.5).floor() as f32 - edge;
        origin.x += inset(border.x);
        origin.y += inset(border.y);
    }
    origin
}

fn svg_brush(paint: &css::SvgPaint) -> crate::PathBrush {
    match paint {
        css::SvgPaint::Color(value) => crate::PathBrush::Color(color(*value)),
        css::SvgPaint::Gradient(gradient) => {
            crate::PathBrush::Gradient(Arc::new(crate::resolve_gradient(gradient, Rect::default())))
        }
    }
}

fn svg_stroke(style: &css::SvgStroke) -> kurbo::Stroke {
    let cap = match style.line_cap {
        css::LineCap::Butt => kurbo::Cap::Butt,
        css::LineCap::Round => kurbo::Cap::Round,
        css::LineCap::Square => kurbo::Cap::Square,
    };
    let join = match style.line_join {
        css::LineJoin::Miter => kurbo::Join::Miter,
        css::LineJoin::Round => kurbo::Join::Round,
        css::LineJoin::Bevel => kurbo::Join::Bevel,
    };
    kurbo::Stroke::new(f64::from(style.width))
        .with_caps(cap)
        .with_join(join)
        .with_miter_limit(f64::from(style.miter_limit))
        .with_dashes(
            f64::from(style.dash_offset),
            style.dash_array.iter().map(|&length| f64::from(length)),
        )
}

fn reference_box(fragment: &css::Fragment, border: Rect, area: css::GeometryBox) -> Rect {
    let shape = RoundedRect::new(border, [Size::default(); 4]);
    match area {
        css::GeometryBox::Margin => shape.inset(edges(fragment.margin).map(|side| -side)).rect,
        css::GeometryBox::Padding => shape.inset(edges(fragment.border)).rect,
        css::GeometryBox::Content | css::GeometryBox::Fill => {
            shape
                .inset(edges(fragment.border))
                .inset(edges(fragment.padding))
                .rect
        }
        css::GeometryBox::Border | css::GeometryBox::Stroke | css::GeometryBox::View => shape.rect,
    }
}

fn area(clip: css::BackgroundClip) -> input::BoxArea {
    match clip {
        css::BackgroundClip::Border => input::BoxArea::Border,
        css::BackgroundClip::Padding => input::BoxArea::Padding,
        css::BackgroundClip::Content => input::BoxArea::Content,
        css::BackgroundClip::Text => input::BoxArea::Text,
    }
}

fn clip_shape(clip: &css::Clip, reference: Rect) -> ClipShape {
    match &clip.shape {
        css::ClipShape::Box => ClipShape::Rect(reference),
        css::ClipShape::Inset {
            edges: inset,
            radii: corners,
        } => {
            let reference = RoundedRect::new(reference, [Size::default(); 4])
                .inset([
                    resolve_length(inset.top, reference.size.height),
                    resolve_length(inset.right, reference.size.width),
                    resolve_length(inset.bottom, reference.size.height),
                    resolve_length(inset.left, reference.size.width),
                ])
                .rect;
            ClipShape::RoundedRect(RoundedRect::new(reference, radii(*corners, reference.size)))
        }
        css::ClipShape::Ellipse { center, radii } => {
            let center = resolve_position(*center, reference.size);
            let radii = resolve_position(*radii, reference.size);
            let ellipse = kurbo::Ellipse::new(
                (
                    f64::from(reference.origin.x + center.x),
                    f64::from(reference.origin.y + center.y),
                ),
                (f64::from(radii.x), f64::from(radii.y)),
                0.0,
            );
            // A huge one would take millions of curves to be as exact.
            let radii = ellipse.radii();
            let accuracy = (radii.x.max(radii.y) * 1e-10).max(0.01);
            ClipShape::Path(Arc::new(ellipse.to_path(accuracy)), FillRule::NonZero)
        }
        css::ClipShape::Polygon {
            points,
            fill_rule: rule,
        } => {
            let commands: Vec<_> = points
                .iter()
                .enumerate()
                .map(|(i, &point)| {
                    let point = resolve_position(point, reference.size);
                    if i == 0 {
                        css::PathCommand::Move(point)
                    } else {
                        css::PathCommand::Line(point)
                    }
                })
                .collect();
            ClipShape::Path(
                Arc::new(path(&commands, reference.origin, true)),
                fill_rule(*rule),
            )
        }
        css::ClipShape::Path {
            commands,
            fill_rule: rule,
        } => ClipShape::Path(
            Arc::new(path(commands, reference.origin, true)),
            fill_rule(*rule),
        ),
    }
}

fn path(commands: &[css::PathCommand], origin: Point, close: bool) -> kurbo::BezPath {
    let convert = |p: Point| (f64::from(p.x + origin.x), f64::from(p.y + origin.y));
    let mut path = kurbo::BezPath::new();
    let mut open = false;
    for command in commands {
        match *command {
            css::PathCommand::Move(point) => {
                if close && open {
                    path.close_path();
                }
                path.move_to(convert(point));
                open = true;
            }
            css::PathCommand::Line(point) => path.line_to(convert(point)),
            css::PathCommand::Quad { control, to } => path.quad_to(convert(control), convert(to)),
            css::PathCommand::Cubic {
                control1,
                control2,
                to,
            } => path.curve_to(convert(control1), convert(control2), convert(to)),
            css::PathCommand::Close => {
                path.close_path();
                open = false;
            }
        }
    }
    if close && open {
        path.close_path();
    }
    path
}

fn fill_rule(rule: css::FillRule) -> FillRule {
    match rule {
        css::FillRule::NonZero => FillRule::NonZero,
        css::FillRule::EvenOdd => FillRule::EvenOdd,
    }
}

pub(crate) fn border_side(side: css::BorderSide, width: f32) -> BorderSide {
    use css::BorderStyle as Style;
    let style = match side.style {
        Style::None => BorderStyle::None,
        Style::Hidden => BorderStyle::Hidden,
        Style::Solid => BorderStyle::Solid,
        Style::Dotted => BorderStyle::Dotted,
        Style::Dashed => BorderStyle::Dashed,
        Style::Double => BorderStyle::Double,
        Style::Groove => BorderStyle::Groove,
        Style::Ridge => BorderStyle::Ridge,
        Style::Inset => BorderStyle::Inset,
        Style::Outset => BorderStyle::Outset,
    };
    BorderSide {
        style,
        width,
        color: color(side.color),
        current_color: false,
    }
}

fn shadow(value: css::Shadow) -> Shadow {
    Shadow {
        offset: value.offset,
        blur: value.blur,
        spread: value.spread,
        color: color(value.color),
        inset: value.inset,
    }
}

pub(crate) fn filter(value: css::Filter) -> Filter {
    match value {
        css::Filter::Blur(v) => Filter::Blur(v),
        css::Filter::Brightness(v) => Filter::Brightness(v),
        css::Filter::Contrast(v) => Filter::Contrast(v),
        css::Filter::DropShadow(v) => Filter::DropShadow(shadow(v)),
        // Its blur is that of a text shadow, which is given as twice as much.
        css::Filter::ShadowOnly(v) => Filter::TextShadow(Shadow {
            blur: v.blur * 2.0,
            ..shadow(v)
        }),
        css::Filter::Grayscale(v) => Filter::Grayscale(v),
        css::Filter::HueRotate(v) => Filter::HueRotate(v),
        css::Filter::Invert(v) => Filter::Invert(v),
        css::Filter::Opacity(v) => Filter::Opacity(v),
        css::Filter::Saturate(v) => Filter::Saturate(v),
        css::Filter::Sepia(v) => Filter::Sepia(v),
    }
}

pub(crate) fn resolve_transforms(transforms: &[css::Transform], size: Size) -> crate::Matrix {
    transforms.iter().fold(IDENTITY, |result, transform| {
        let matrix = match *transform {
            css::Transform::Matrix(matrix) => matrix,
            css::Transform::Translate { xy, z } => {
                let xy = resolve_position(xy, size);
                translation(xy.x, xy.y, z)
            }
            css::Transform::Rotate { .. }
            | css::Transform::Scale { .. }
            | css::Transform::Skew { .. } => transform.matrix(size),
        };
        multiply(result, matrix)
    })
}

pub(crate) fn color(value: css::PaintColor) -> PaintColor {
    let [r, g, b] = value.components;
    PaintColor {
        space: color_space(value.space),
        rgba: [r, g, b, value.alpha],
    }
}

pub(crate) fn color_space(space: css::ColorSpace) -> ColorSpace {
    use css::ColorSpace as Space;
    match space {
        Space::Srgb => ColorSpace::Srgb,
        Space::SrgbLinear => ColorSpace::SrgbLinear,
        Space::DisplayP3 => ColorSpace::DisplayP3,
        Space::DisplayP3Linear => ColorSpace::DisplayP3Linear,
        Space::A98Rgb => ColorSpace::A98Rgb,
        Space::ProphotoRgb => ColorSpace::ProPhotoRgb,
        Space::Rec2020 => ColorSpace::Rec2020,
        Space::XyzD50 => ColorSpace::XyzD50,
        Space::XyzD65 => ColorSpace::XyzD65,
        Space::Hsl => ColorSpace::Hsl,
        Space::Hwb => ColorSpace::Hwb,
        Space::Lab => ColorSpace::Lab,
        Space::Lch => ColorSpace::Lch,
        Space::Oklab => ColorSpace::Oklab,
        Space::Oklch => ColorSpace::Oklch,
    }
}
