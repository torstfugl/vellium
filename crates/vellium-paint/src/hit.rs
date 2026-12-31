// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use kurbo::Shape;
use vellium_types::{
    DocumentId, DocumentNode, NodeId, Point, Rect, Size,
    fragment::Cursor,
    host::ListenerFlags,
    render::{FrameId, Viewport},
};

use crate::{
    ClipId, ClipShape, CommittedFrame, FillRule, Matrix, PropertyRefs, PropertyTrees, RoundedRect,
    input::MirrorRead,
    planes::{COPLANAR, Plane, plane_depth, planes, planes_of},
    properties::{Backface, StickyNode, flatten, has_depth, multiply, translation},
};

#[derive(Clone, Debug, Default)]
pub struct HitTestTree {
    /// Outside presses dismiss this presented menu before any app scrollbar default.
    pub active_menu: Option<DocumentId>,
    pub(crate) document_spaces: Arc<BTreeMap<DocumentId, crate::TransformId>>,
    pub(crate) document_clips: Arc<BTreeMap<DocumentId, ClipId>>,
    /// Back-to-front CSS paint order.
    pub regions: Arc<[HitRegion]>,
}

impl HitTestTree {
    pub fn contains_document(&self, document: DocumentId) -> bool {
        self.document_spaces.contains_key(&document)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HitRegion {
    pub document: vellium_types::DocumentId,
    pub target: NodeId,
    pub props: PropertyRefs,
    pub shape: RoundedRect,
    pub cursor: Cursor,
    pub pointer_events: bool,
    pub listeners: ListenerFlags,
    /// The innermost scroller that moves what is inside the region.
    pub scroll: crate::ScrollId,
    pub scrollbar: Option<ScrollbarRegion>,
    /// A drawing. Only the document knows what is where in it.
    pub drawn: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollbarRegion {
    pub bar: crate::Scrollbar,
    pub viewport: bool,
}

#[derive(Debug)]
pub struct ScrollbarHit<'a> {
    pub target: NodeId,
    pub node: &'a crate::ScrollNode,
    pub axis: Option<crate::ScrollAxis>,
    pub part: Option<vellium_types::fragment::ScrollbarPart>,
    pub local: Point,
    pub geometry: Option<crate::ScrollbarGeometry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub document: vellium_types::DocumentId,
    pub local: Point,
    pub target: NodeId,
    pub cursor: Cursor,
    pub listeners: ListenerFlags,
    pub scroll_chain: Box<[DocumentNode]>,
}

#[derive(Debug)]
pub struct HitSnapshot {
    pub frame: FrameId,
    pub viewport: Viewport,
    pub regions: HitTestTree,
    pub resolved: Arc<ResolvedHitProperties>,
    pub scrolls: Box<[crate::ScrollNode]>,
    pub sampled_at: Option<Instant>,
    gaps: Box<[Gap]>,
}

/// A scroller shown at an offset whose view the hit regions do not cover.
#[derive(Debug)]
struct Gap {
    /// The transform that scrolls its content, the space of `view` and `reach`.
    space: crate::TransformId,
    scroll: crate::ScrollId,
    view: Rect,
    reach: Rect,
}

impl vellium_types::render::InputCoordinates for HitSnapshot {
    fn document_point(&self, document: DocumentId, window: Point) -> Option<Point> {
        HitSnapshot::document_point(self, document, window)
    }
}

/// What there was to hit in a frame.
#[derive(Clone, Debug)]
pub struct HitState(Arc<[HitRegion]>, Arc<ResolvedHitProperties>);

impl PartialEq for HitState {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) && self.1.world == other.1.world
    }
}

impl HitSnapshot {
    /// Resolve the same transforms and scroll offsets used to render the frame.
    pub fn new(committed: &CommittedFrame) -> Self {
        Self {
            frame: committed.id,
            viewport: committed.viewport,
            regions: committed.frame.hit_test.clone(),
            resolved: Arc::new(ResolvedHitProperties::new(&committed.frame.property_trees)),
            scrolls: committed.frame.property_trees.scrolls.clone(),
            sampled_at: None,
            gaps: gaps(&committed.frame.property_trees),
        }
    }

    /// What there is to hit, if a drawing is at `css`. What is under a pointer
    /// there can change without another box getting there.
    pub fn drawing_at(&self, css: Point) -> Option<HitState> {
        hit_region(&self.regions, &self.resolved, &self.scrolls, css)
            .filter(|region| region.drawn)
            .map(|_| HitState(self.regions.regions.clone(), self.resolved.clone()))
    }

    /// Whether the hit regions are complete at `css`, which they are unless
    /// a scroller is shown where the display list does not cover its view.
    /// The document hit tests a point they leave out against its own tree.
    pub fn covers(&self, css: Point) -> bool {
        self.gap(css).is_none()
    }

    /// The innermost scroller whose view the hit regions leave out at `css`
    /// with the scrollers around it, innermost first, and the listeners on
    /// the event path of the scroller and of its whole document.
    pub fn gap_scroller(&self, css: Point) -> Option<(Box<[DocumentNode]>, ListenerFlags)> {
        let gap = self.gap(css)?;
        let owner = self.scrolls[gap.scroll.0 as usize].owner;
        let mut regions = self
            .regions
            .regions
            .iter()
            .filter(|region| region.document == owner.document);
        let around = regions
            .clone()
            .map(|region| region.listeners)
            .reduce(|all, next| {
                ListenerFlags::from_bits(all.bits() & next.bits()).unwrap_or_default()
            })
            .unwrap_or_default();
        // The scroller's box or scrollbar region carries its own path listeners.
        let own = regions
            .find(|region| region.target == owner.node)
            .map_or(0, |region| region.listeners.bits());
        let listeners = ListenerFlags::from_bits(around.bits() | own).unwrap_or_default();
        Some((scroll_chain(&self.scrolls, gap.scroll), listeners))
    }

    fn gap(&self, css: Point) -> Option<&Gap> {
        self.gaps
            .iter()
            .filter(|gap| {
                self.resolved.inverse[gap.space.0 as usize]
                    .and_then(|inverse| inverse.project(css))
                    .is_some_and(|at| gap.view.contains(at) && !gap.reach.contains(at))
            })
            // Scroll nodes come in tree order, so a nested scroller comes last.
            .max_by_key(|gap| gap.scroll.0)
    }
    /// Convert any window CSS point to a presented document's viewport, including
    /// coalesced samples and captured pointers outside the iframe's hit region.
    pub fn document_point(&self, document: DocumentId, css: Point) -> Option<Point> {
        let space = self.regions.document_spaces.get(&document)?;
        self.resolved.inverse[space.0 as usize]?.project(css)
    }

    /// Convert a point in `document`'s viewport CSS space into window CSS space.
    pub fn document_to_window(&self, document: DocumentId, local: Point) -> Option<Point> {
        let space = self.regions.document_spaces.get(&document)?;
        project_point(local, self.resolved.world[space.0 as usize])
    }

    /// Visible rectangle of `document` in its own viewport CSS space, clipped
    /// by the window viewport, its embedding iframe content box, and every
    /// ancestor clip along the frame chain.
    pub fn document_visible_rect(&self, document: DocumentId) -> Option<Rect> {
        let space = self.regions.document_spaces.get(&document)?;
        let inverse = self.resolved.inverse[space.0 as usize]?;
        let mut visible = Rect::new(0.0, 0.0, self.viewport.css.width, self.viewport.css.height);
        let mut clip = self
            .regions
            .document_clips
            .get(&document)
            .copied()
            .unwrap_or(ClipId(0));
        while clip != ClipId(0) {
            let node = &self.resolved.clips[clip.0 as usize];
            if let Some(shape) = &node.shape {
                let Some(next) = self.clip_window_rect(visible, node.space, shape) else {
                    return Some(Rect::default());
                };
                visible = next;
            }
            clip = node.parent;
        }
        if visible.size.width <= 0.0 || visible.size.height <= 0.0 {
            return Some(Rect::default());
        }
        project_inverse_bounds(visible, inverse)
    }

    fn clip_window_rect(
        &self,
        visible: Rect,
        space: crate::TransformId,
        shape: &ClipShape,
    ) -> Option<Rect> {
        let world = self.resolved.world[space.0 as usize];
        match shape {
            ClipShape::Rect(rect) => crate::project_bounds(*rect, world)
                .map_or(Some(visible), |bounds| visible.intersection(&bounds)),
            ClipShape::RoundedRect(rounded) => crate::project_bounds(rounded.rect, world)
                .map_or(Some(visible), |bounds| visible.intersection(&bounds)),
            ClipShape::Path(path, _) => {
                let b = path.bounding_box();
                let rect = Rect::new(
                    b.x0 as f32,
                    b.y0 as f32,
                    b.width() as f32,
                    b.height() as f32,
                );
                crate::project_bounds(rect, world)
                    .map_or(Some(visible), |bounds| visible.intersection(&bounds))
            }
            ClipShape::AxisAligned {
                rect,
                axes: [clip_x, clip_y],
            } => {
                if !clip_x && !clip_y {
                    return Some(visible);
                }
                if *clip_x && *clip_y {
                    return crate::project_bounds(*rect, world)
                        .map_or(Some(visible), |bounds| visible.intersection(&bounds));
                }
                let Some(inv) = self.resolved.inverse[space.0 as usize] else {
                    return Some(visible);
                };
                let Some(local) = project_inverse_bounds(visible, inv) else {
                    return Some(visible);
                };
                let x0 = if *clip_x {
                    local.origin.x.max(rect.origin.x)
                } else {
                    local.origin.x
                };
                let y0 = if *clip_y {
                    local.origin.y.max(rect.origin.y)
                } else {
                    local.origin.y
                };
                let x1 = if *clip_x {
                    local.max_x().min(rect.max_x())
                } else {
                    local.max_x()
                };
                let y1 = if *clip_y {
                    local.max_y().min(rect.max_y())
                } else {
                    local.max_y()
                };
                if x1 <= x0 || y1 <= y0 {
                    return None;
                }
                crate::project_bounds(Rect::new(x0, y0, x1 - x0, y1 - y0), world)
                    .map_or(Some(visible), |bounds| visible.intersection(&bounds))
            }
        }
    }

    pub fn scrollbar_at(&self, point: Point) -> Option<ScrollbarHit<'_>> {
        if !Rect::new(0., 0., self.viewport.css.width, self.viewport.css.height).contains(point) {
            return None;
        }
        let region = hit_region(&self.regions, &self.resolved, &self.scrolls, point)?;
        self.scrollbar_hit(region, point)
    }

    /// A captured drag retains the owner's local coordinate space outside
    /// the viewport and across resize. The latest presentation supplies the range.
    pub fn captured_scrollbar(
        &self,
        owner: DocumentNode,
        slot: usize,
        point: Point,
    ) -> Option<ScrollbarHit<'_>> {
        let region = self.regions.regions.iter().rev().find(|region| {
            region.pointer_events
                && region.scrollbar.as_ref().is_some_and(|s| {
                    self.scrolls[region.scroll.0 as usize].owner == owner && s.bar.slot() == slot
                })
        })?;
        self.scrollbar_hit(region, point)
    }

    fn scrollbar_hit(&self, region: &HitRegion, point: Point) -> Option<ScrollbarHit<'_>> {
        let s = region.scrollbar.as_ref()?;
        let node = &self.scrolls[region.scroll.0 as usize];
        let local = self.resolved.inverse[region.props.transform.0 as usize]?.project(point)?;
        let interaction = node.scrollbar_interaction[s.bar.slot()];
        let bounds = s.bar.presented_bounds(region.shape.rect, interaction);
        let geometry = s.bar.geometry(bounds, node, interaction);
        let part = if s.bar.axis.is_none() {
            Some(vellium_types::fragment::ScrollbarPart::Corner)
        } else {
            geometry.as_ref()?.hit(local)
        };
        Some(ScrollbarHit {
            target: region.target,
            node,
            axis: s.bar.axis,
            part,
            local,
            geometry,
        })
    }
}

pub fn hit_test(snapshot: &HitSnapshot, css: Point) -> Option<Hit> {
    let Size { width, height } = snapshot.viewport.css;
    if !vellium_types::Rect::new(0.0, 0.0, width, height).contains(css) {
        return None;
    }
    let region = hit_region(
        &snapshot.regions,
        &snapshot.resolved,
        &snapshot.scrolls,
        css,
    )?;
    Some(Hit {
        document: region.document,
        local: snapshot.document_point(region.document, css)?,
        target: region.target,
        cursor: region.cursor,
        listeners: region.listeners,
        scroll_chain: scroll_chain(&snapshot.scrolls, region.scroll),
    })
}

fn scroll_chain(scrolls: &[crate::ScrollNode], scroll: crate::ScrollId) -> Box<[DocumentNode]> {
    let node = |id: crate::ScrollId| (id.0 != 0).then(|| &scrolls[id.0 as usize]);
    std::iter::successors(node(scroll), |inner| node(inner.parent))
        .map(|scroller| scroller.owner)
        .collect()
}

pub fn hit_test_tree(
    tree: &HitTestTree,
    properties: &PropertyTrees,
    point: Point,
) -> Option<NodeId> {
    let resolved = ResolvedHitProperties::new(properties);
    hit_region(tree, &resolved, &properties.scrolls, point)
        .filter(|r| !r.scrollbar.as_ref().is_some_and(|s| s.viewport))
        .map(|region| region.target)
}

/// Every element with a hit region under the point, topmost first, each once.
/// `hit_test_tree` is the first of them. Like it, this leaves out elements
/// with `pointer-events: none`, as Chromium's `elementsFromPoint` does.
pub fn hit_test_tree_all(
    tree: &HitTestTree,
    properties: &PropertyTrees,
    point: Point,
) -> Vec<NodeId> {
    let resolved = ResolvedHitProperties::new(properties);
    let mut nodes: Vec<NodeId> = Vec::new();
    for region in tree.regions.iter().rev() {
        if !region.pointer_events
            || region.scrollbar.as_ref().is_some_and(|s| s.viewport)
            || !region_contains(region, &resolved, &properties.scrolls, point)
            || nodes.contains(&region.target)
        {
            continue;
        }
        nodes.push(region.target);
    }
    nodes
}

fn hit_region<'a>(
    tree: &'a HitTestTree,
    properties: &ResolvedHitProperties,
    scrolls: &[crate::ScrollNode],
    point: Point,
) -> Option<&'a HitRegion> {
    let mut hits = tree.regions.iter().rev().filter(|region| {
        region.pointer_events && region_contains(region, properties, scrolls, point)
    });
    let last = hits.next()?;
    // What is in a 3D context is right after each other in paint order, and
    // only that can be nearer.
    let context = |region: &HitRegion| {
        let planes = planes_of(&properties.planes, region.props.transform);
        planes.last().map(|plane| plane.context)
    };
    let Some(around) = context(last) else {
        return Some(last);
    };
    hits.take_while(|region| context(region) == Some(around))
        .fold(last, |top, region| {
            if properties.is_nearer(region, top, point) {
                region
            } else {
                top
            }
        })
        .into()
}

fn region_contains(
    region: &HitRegion,
    properties: &ResolvedHitProperties,
    scrolls: &[crate::ScrollNode],
    point: Point,
) -> bool {
    properties.inverse[region.props.transform.0 as usize]
        .and_then(|inverse| inverse.project(point))
        .is_some_and(|local| match &region.scrollbar {
            Some(s) => {
                let state = scrolls[region.scroll.0 as usize].scrollbar_interaction[s.bar.slot()];
                (!s.bar.appearance.overlay || state.overlay_opacity > 0.)
                    && s.bar
                        .presented_bounds(region.shape.rect, state)
                        .contains(local)
            }
            None => properties.in_box(region.shape, region.props.transform, point, local),
        })
        && properties.inside_clip(region.props.clip, point)
}

#[derive(Debug)]
pub struct ResolvedHitProperties {
    world: Box<[Matrix]>,
    inverse: Box<[Option<InversePlane>]>,
    clips: Arc<[crate::ClipNode]>,
    /// See [`crate::planes`].
    planes: Box<[Option<Plane>]>,
}

impl ResolvedHitProperties {
    fn new(properties: &PropertyTrees) -> Self {
        let world = world_transforms(properties).into_boxed_slice();
        let inverse = world.iter().copied().map(InversePlane::new).collect();
        Self {
            world,
            inverse,
            clips: properties.clips.clone(),
            planes: planes(&properties.transforms),
        }
    }

    /// Whether a region is in a plane in front of that of another one at a
    /// point, in the outermost 3D context in which their planes differ.
    fn is_nearer(&self, region: &HitRegion, other: &HitRegion, point: Point) -> bool {
        let planes = |region: &HitRegion| {
            let mut planes: Vec<_> = planes_of(&self.planes, region.props.transform).collect();
            planes.reverse();
            planes
        };
        let (own, others) = (planes(region), planes(other));
        let differs = own
            .iter()
            .zip(&others)
            .find(|(own, other)| own.transform != other.transform)
            .filter(|(own, other)| own.context == other.context);
        let depth = |plane: &Plane| {
            let [x, y, z] = plane_depth(self.world[plane.transform.0 as usize])?;
            Some(x * f64::from(point.x) + y * f64::from(point.y) + z)
        };
        differs
            .and_then(|(own, other)| Some(depth(own)? - depth(other)?))
            .is_some_and(|nearer| nearer > COPLANAR)
    }

    /// Whether a box takes a point, which is `local` in its space. As in
    /// Chromium, a box takes every pixel that it touches.
    fn in_box(
        &self,
        shape: RoundedRect,
        space: crate::TransformId,
        point: Point,
        local: Point,
    ) -> bool {
        rounded_contains(shape, local)
            || self.inverse[space.0 as usize]
                .and_then(|inverse| inverse.pixel(point, local))
                .is_some_and(|pixel| touches(shape.rect, &pixel) && rounded_touches(shape, &pixel))
    }

    fn inside_clip(&self, mut clip: ClipId, point: Point) -> bool {
        while clip != ClipId(0) {
            let node = &self.clips[clip.0 as usize];
            if let Some(shape) = &node.shape
                && !self.inverse[node.space.0 as usize]
                    .and_then(|inverse| inverse.project(point))
                    .is_some_and(|local| match shape {
                        ClipShape::RoundedRect(shape) if node.overflow => {
                            self.in_box(*shape, node.space, point, local)
                        }
                        shape => clip_contains(shape, local),
                    })
            {
                return false;
            }
            clip = node.parent;
        }
        true
    }
}

fn gaps(properties: &PropertyTrees) -> Box<[Gap]> {
    properties
        .transforms
        .iter()
        .enumerate()
        .filter_map(|(index, transform)| {
            let scroll = properties.scrolls.get(transform.scroll.0 as usize)?;
            let covers = scroll
                .covers
                .filter(|_| transform.scroll != crate::ScrollId(0))?;
            let at = scroll.initial_offset;
            (!scroll.covers_view(at)).then(|| Gap {
                space: crate::TransformId(index as u32),
                scroll: transform.scroll,
                view: Rect {
                    origin: scroll.scrollport.origin.offset(at),
                    size: scroll.scrollport.size,
                },
                reach: scroll.reach(covers),
            })
        })
        .collect()
}

pub fn world_transforms(properties: &PropertyTrees) -> Vec<Matrix> {
    let mut world = Vec::with_capacity(properties.transforms.len());
    // Up to the first node with a depth there is nothing to flatten.
    let mut deep = false;
    // The boxes that stick and how far each has moved, by their node.
    let mut stuck: Vec<(usize, Point)> = Vec::new();
    for (index, node) in properties.transforms.iter().enumerate() {
        let mut local = node.local;
        deep = deep || has_depth(&local);
        if let Some(sticky) = node.sticky {
            let scroll = &properties.scrolls[sticky.scroll.0 as usize];
            // Those around it in the same scroller have moved it already.
            let mut at = scroll.initial_offset;
            let mut parent = node.parent.0 as usize;
            while !stuck.is_empty() {
                let around = &properties.transforms[parent];
                if around
                    .sticky
                    .is_some_and(|around| around.scroll == sticky.scroll)
                    && let Ok(found) = stuck.binary_search_by_key(&parent, |&(index, _)| index)
                {
                    let moved = stuck[found].1;
                    at = Point {
                        x: at.x - moved.x,
                        y: at.y - moved.y,
                    };
                }
                if parent == 0 {
                    break;
                }
                parent = around.parent.0 as usize;
            }
            let offset = sticky_offset(sticky, scroll.scrollport, at);
            stuck.push((index, offset));
            local = multiply(translation(offset.x, offset.y, 0.0), local);
        }
        if node.scroll != crate::ScrollId(0) {
            let offset = properties.scrolls[node.scroll.0 as usize].initial_offset;
            local = multiply(local, translation(-offset.x, -offset.y, 0.0));
        }
        if let Some(&parent) = world.get(node.parent.0 as usize) {
            let parent = if deep && node.flattens {
                flatten(parent)
            } else {
                parent
            };
            local = multiply(parent, local);
        }
        world.push(local);
    }
    hide_backfaces(properties, &mut world);
    world
}

/// Leaves no room for what shows its back and hides it, so that nothing is
/// drawn or hit there.
fn hide_backfaces(properties: &PropertyTrees, world: &mut [Matrix]) {
    let nodes = &properties.transforms;
    if !nodes.iter().any(|node| node.backface == Backface::Hidden) {
        return;
    }
    // The transform in the 3D context around, which decides what side shows.
    let mut within: Vec<Matrix> = Vec::with_capacity(nodes.len());
    let mut hidden: Vec<bool> = Vec::with_capacity(nodes.len());
    for (node, world) in nodes.iter().zip(world) {
        let parent = node.parent.0 as usize;
        let around = within.get(parent).filter(|_| !node.flattens);
        within.push(around.map_or(node.local, |&around| multiply(around, node.local)));
        // As in Chromium, a transform of its own gives a box its own side, also
        // in a flat parent.
        let hides = match node.backface {
            Backface::Inherited => hidden.get(parent).is_some_and(|&hidden| hidden),
            Backface::Visible => false,
            Backface::Hidden => faces_away(&within[within.len() - 1]),
        };
        hidden.push(hides);
        if hides {
            *world = [[0.0; 4], [0.0; 4], [0.0; 4], [0.0, 0.0, 0.0, 1.0]];
        }
    }
}

/// Whether the plane z = 0 shows its back, as Chromium's
/// `gfx::Transform::IsBackFaceVisible` tells. A mirrored plane does not.
fn faces_away(matrix: &Matrix) -> bool {
    let m = matrix.map(|column| column.map(f64::from));
    // The determinant without a column and a row.
    let minor = |column: usize, row: usize| {
        let rest = |without: usize| {
            let mut all = (0..4).filter(move |&index| index != without);
            std::array::from_fn::<_, 3, _>(|_| all.next().unwrap_or_default())
        };
        let ([a, b, c], [x, y, z]) = (rest(column), rest(row));
        m[a][x] * (m[b][y] * m[c][z] - m[b][z] * m[c][y])
            - m[b][x] * (m[a][y] * m[c][z] - m[a][z] * m[c][y])
            + m[c][x] * (m[a][y] * m[b][z] - m[a][z] * m[b][y])
    };
    let determinant: f64 = (0..4)
        .map(|column| {
            let sign = if column % 2 == 0 { 1.0 } else { -1.0 };
            sign * m[column][0] * minor(column, 0)
        })
        .sum();
    minor(2, 2) * determinant < 0.0
}

fn sticky_offset(sticky: StickyNode, port: Rect, scroll: Point) -> Point {
    let normal = sticky.normal_rect;
    let containing = sticky.containing_rect;
    let [top, right, bottom, left] = sticky.insets;
    Point {
        x: sticky_axis(
            [normal.origin.x, normal.max_x()],
            [containing.origin.x, containing.max_x()],
            [port.origin.x + scroll.x, port.max_x() + scroll.x],
            [left, right],
        ),
        y: sticky_axis(
            [normal.origin.y, normal.max_y()],
            [containing.origin.y, containing.max_y()],
            [port.origin.y + scroll.y, port.max_y() + scroll.y],
            [top, bottom],
        ),
    }
}

fn sticky_axis(
    [start, end]: [f32; 2],
    [containing_start, containing_end]: [f32; 2],
    [port_start, port_end]: [f32; 2],
    [start_inset, end_inset]: [Option<f32>; 2],
) -> f32 {
    let view_start = port_start + start_inset.unwrap_or_default();
    let mut shift = start_inset.map_or(0.0, |_| (view_start - start).max(0.0));
    if let Some(end_inset) = end_inset {
        let view_end = (port_end - end_inset).max(view_start + end - start);
        shift = shift.min(view_end - end);
    }
    shift.clamp(
        (containing_start - start).min(0.0),
        (containing_end - end).max(0.0),
    )
}

/// Projective inverse restricted to the painted z=0 plane. Inverting the
/// full 4x4 and inserting a screen-space z=0 would miss tilted planes.
#[derive(Clone, Copy, Debug)]
pub struct InversePlane(pub [[f64; 3]; 3]);

impl InversePlane {
    pub fn new(world: Matrix) -> Option<Self> {
        let [x, y, w] = [0, 1, 3].map(|i| [0, 1, 3].map(|j| f64::from(world[i][j])));
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let adjugate = [cross(y, w), cross(w, x), cross(x, y)];
        let determinant: f64 = (0..3).map(|i| x[i] * adjugate[0][i]).sum();
        if determinant == 0.0 || !determinant.is_finite() {
            return None;
        }
        Some(Self(
            adjugate.map(|row| row.map(|value| value / determinant)),
        ))
    }

    /// The pixel that has a point at its top left corner, which is at `local`.
    fn pixel(self, point: Point, local: Point) -> Option<[Point; 4]> {
        let [[a, b, _], [c, d, _], last] = self.0;
        let moves_only = [a, b, c, d] == [1.0, 0.0, 0.0, 1.0] && last == [0.0, 0.0, 1.0];
        let corner = |x, y| {
            let by = Point { x, y };
            if moves_only {
                Some(local.offset(by))
            } else {
                self.project(point.offset(by))
            }
        };
        Some([
            local,
            corner(1.0, 0.0)?,
            corner(1.0, 1.0)?,
            corner(0.0, 1.0)?,
        ])
    }

    pub fn project(self, point: Point) -> Option<Point> {
        let x = f64::from(point.x);
        let y = f64::from(point.y);
        let [u, v, w] = self.0.map(|row| row[0] * x + row[1] * y + row[2]);
        let local = Point {
            x: (u / w) as f32,
            y: (v / w) as f32,
        };
        (w > 0.0 && local.x.is_finite() && local.y.is_finite()).then_some(local)
    }
}

fn project_point(point: Point, matrix: Matrix) -> Option<Point> {
    let x = point.x;
    let y = point.y;
    let w = matrix[0][3] * x + matrix[1][3] * y + matrix[3][3];
    if w <= 0.0 {
        return None;
    }
    let out = Point {
        x: (matrix[0][0] * x + matrix[1][0] * y + matrix[3][0]) / w,
        y: (matrix[0][1] * x + matrix[1][1] * y + matrix[3][1]) / w,
    };
    (out.x.is_finite() && out.y.is_finite()).then_some(out)
}

fn project_inverse_bounds(rect: Rect, inverse: InversePlane) -> Option<Rect> {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for x in [rect.origin.x, rect.max_x()] {
        for y in [rect.origin.y, rect.max_y()] {
            let projected = inverse.project(Point { x, y })?;
            min[0] = min[0].min(projected.x);
            min[1] = min[1].min(projected.y);
            max[0] = max[0].max(projected.x);
            max[1] = max[1].max(projected.y);
        }
    }
    Some(Rect::new(min[0], min[1], max[0] - min[0], max[1] - min[1]))
}

fn clip_contains(shape: &ClipShape, point: Point) -> bool {
    match shape {
        ClipShape::Rect(rect) => rect.contains(point),
        ClipShape::RoundedRect(shape) => rounded_contains(*shape, point),
        ClipShape::Path(path, rule) => {
            let winding = path.winding(kurbo::Point::new(f64::from(point.x), f64::from(point.y)));
            match rule {
                FillRule::NonZero => winding != 0,
                FillRule::EvenOdd => winding.rem_euclid(2) == 1,
            }
        }
        ClipShape::AxisAligned {
            rect,
            axes: [clip_x, clip_y],
        } => {
            (!clip_x || (point.x >= rect.origin.x && point.x < rect.max_x()))
                && (!clip_y || (point.y >= rect.origin.y && point.y < rect.max_y()))
        }
    }
}

/// The rounded corners of a box, each with a map to where its ellipse is the
/// unit circle.
fn corners(shape: RoundedRect) -> impl Iterator<Item = (Rect, impl Fn(Point) -> Point)> {
    let rect = shape.rect;
    let (left, top) = (rect.origin.x, rect.origin.y);
    let (right, bottom) = (rect.max_x(), rect.max_y());
    [
        (left, top, 1.0, 1.0),
        (right, top, -1.0, 1.0),
        (right, bottom, -1.0, -1.0),
        (left, bottom, 1.0, -1.0),
    ]
    .into_iter()
    .zip(shape.radii)
    .filter(|(_, radius)| radius.width > 0.0 && radius.height > 0.0)
    .map(|((x, y, across, down), radius)| {
        let (width, height) = (radius.width, radius.height);
        let from = |at: f32, side: f32, size: f32| if side > 0.0 { at } else { at - size };
        let bounds = Rect::new(from(x, across, width), from(y, down, height), width, height);
        (bounds, move |point: Point| Point {
            x: 1.0 - across * (point.x - x) / width,
            y: 1.0 - down * (point.y - y) / height,
        })
    })
}

fn rounded_contains(shape: RoundedRect, point: Point) -> bool {
    shape.rect.contains(point)
        && corners(shape).all(|(_, to_circle)| {
            let Point { x, y } = to_circle(point);
            x <= 0.0 || y <= 0.0 || x * x + y * y <= 1.0
        })
}

fn sides(quad: &[Point; 4]) -> [(Point, Point); 4] {
    [0, 1, 2, 3].map(|side| (quad[side], quad[(side + 1) % 4]))
}

/// Whether two convex shapes share some area, for one of their sides at a time.
fn touches(rect: Rect, quad: &[Point; 4]) -> bool {
    // A turned box is not at whole pixels to the last bit.
    const NONE: f32 = 1e-3;
    if quad.iter().all(|point| point.x <= rect.origin.x + NONE)
        || quad.iter().all(|point| point.y <= rect.origin.y + NONE)
        || quad.iter().all(|point| point.x >= rect.max_x() - NONE)
        || quad.iter().all(|point| point.y >= rect.max_y() - NONE)
    {
        return false;
    }
    let (left, top) = (rect.origin.x, rect.origin.y);
    let (right, bottom) = (rect.max_x(), rect.max_y());
    let of_rect = [(left, top), (right, top), (right, bottom), (left, bottom)];
    let of_quad = quad.map(|point| (point.x, point.y));
    sides(quad)
        .map(|(a, b)| (b.y - a.y, a.x - b.x))
        .into_iter()
        .all(|(x, y)| {
            let range = |points: &[(f32, f32); 4]| {
                let along = points.map(|(px, py)| px * x + py * y);
                let min = along.into_iter().fold(f32::INFINITY, f32::min);
                (min, along.into_iter().fold(f32::NEG_INFINITY, f32::max))
            };
            let (a, b) = (range(&of_rect), range(&of_quad));
            a.0 < b.1 && b.0 < a.1
        })
}

/// Whether a pixel reaches into the ellipse of every corner that it is at.
fn rounded_touches(shape: RoundedRect, pixel: &[Point; 4]) -> bool {
    corners(shape).all(|(bounds, to_circle)| {
        if !touches(bounds, pixel) {
            return true;
        }
        let sides = sides(&pixel.map(to_circle));
        let turns = sides.map(|(a, b)| a.x * b.y - a.y * b.x);
        turns.iter().all(|turn| *turn >= 0.0)
            || turns.iter().all(|turn| *turn <= 0.0)
            || sides.iter().any(|(a, b)| {
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let length = dx * dx + dy * dy;
                let along = if length > 0.0 {
                    (-(a.x * dx + a.y * dy) / length).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                (a.x + along * dx).hypot(a.y + along * dy) <= 1.0
            })
    })
}

pub(crate) fn element_target(mirror: &dyn MirrorRead, mut id: NodeId) -> Option<NodeId> {
    while !id.is_none() {
        if mirror.is_element(id) {
            return Some(id);
        }
        id = mirror.parent(id)?;
    }
    None
}

pub(crate) fn union(a: ListenerFlags, b: ListenerFlags) -> ListenerFlags {
    ListenerFlags::from_bits(a.bits() | b.bits()).expect("union of validated listener flags")
}
