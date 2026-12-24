// SPDX-License-Identifier: MIT
//! Where the nodes of the accessibility tree are. A node that owns a scroll
//! container or a box that CSS moves and scales moves its subtree by a
//! transform, so the bounds below it stay as they are while that changes.
use rustc_hash::{FxHashMap, FxHashSet};
use vellium_types::{
    NodeId, Point, Rect,
    a11y::accesskit as ax,
    fragment::{Fragment, FragmentId, FragmentKind, FragmentTree, PositionKind},
};

use crate::query::{
    Area, Geometry, own_transform, reference_point, takes_transform, transform_reference_box,
};

/// A box with a node of its own that moves what is in it, by its scroll offset
/// or its transform. The first is the viewport, whose node is the document's.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mover {
    pub owner: NodeId,
    pub fragment: FragmentId,
    /// The mover around its node, itself for the viewport.
    pub outer: usize,
    /// Whether it has a transform that [`resizes`].
    pub resizes: bool,
    /// The transform its node was last given.
    pub placed: Option<ax::Affine>,
}

impl Mover {
    /// The mover in the boxes of an element, if there is one.
    pub fn of(
        geometry: &Geometry<'_>,
        owner: NodeId,
        outer: usize,
        parts: &crate::table::Parts,
    ) -> Option<Self> {
        let mover = |fragment: &Fragment, resizes| Self {
            owner,
            fragment: fragment.id,
            outer,
            resizes,
            placed: None,
        };
        let mut boxes = geometry.boxes(owner);
        if let (Some(only), None) = (boxes.next(), boxes.next())
            && resizes(only)
            && !parts.contains_key(&owner)
        {
            return Some(mover(only, true));
        }
        let scroller = geometry.boxes(owner).find(|f| scrolls(f).is_some());
        scroller.map(|fragment| mover(fragment, false))
    }
}

/// How a fragment's geometry reaches the box it is in that resizes, or the
/// client without one: moved by the scroll offsets between, or in a way that
/// only its transform tells.
#[derive(Clone, Copy, Debug)]
struct Path {
    /// The origin of the space it is in, from the groups above it.
    start: Point,
    /// The innermost box around it that resizes.
    base: Option<FragmentId>,
    plain: bool,
    shift: ax::Vec2,
    /// The innermost box around it that moves it.
    mover: Option<FragmentId>,
}

const START: Path = Path {
    start: Point { x: 0.0, y: 0.0 },
    base: None,
    plain: true,
    shift: ax::Vec2::ZERO,
    mover: None,
};

/// A box that resizes, with only scroll offsets between it and its base.
#[derive(Clone, Copy, Debug)]
struct Base {
    around: Option<FragmentId>,
    /// The scroll offsets between.
    shift: ax::Vec2,
    own: ax::Affine,
    /// From inside the box to the client.
    client: ax::Affine,
}

/// The space inside a mover.
#[derive(Clone, Copy)]
struct Space {
    fragment: FragmentId,
    base: Option<FragmentId>,
    plain: bool,
    /// From the inside of the base to this space.
    shift: ax::Vec2,
    outer: usize,
}

/// Places geometry in the spaces of the movers, as they are now.
pub(crate) struct Places<'a> {
    pub geometry: &'a Geometry<'a>,
    /// The boxes with a node that resize.
    resizing: FxHashSet<FragmentId>,
    paths: FxHashMap<FragmentId, Path>,
    bases: FxHashMap<FragmentId, Base>,
    spaces: Vec<Space>,
    /// The bounds of long inline boxes that are known already.
    pub known: FxHashMap<NodeId, ax::Rect>,
}

/// The place of a text run. Its characters are `scale` times as wide where
/// only its bounds could be projected.
pub(crate) struct RunPlace {
    pub bounds: ax::Rect,
    pub transform: Option<ax::Affine>,
    pub scale: f32,
}

impl RunPlace {
    /// The bounds, in the space the run is in.
    pub fn outer(&self) -> ax::Rect {
        self.transform
            .map_or(self.bounds, |t| t.transform_rect_bbox(self.bounds))
    }
}

/// The scroll frame of a box that scrolls. One that only clips never has an
/// offset, and neither has an iframe, whose document scrolls instead.
pub(super) fn scrolls(fragment: &Fragment) -> Option<&vellium_types::fragment::ScrollFrame> {
    fragment
        .scroll
        .as_deref()
        .filter(|_| fragment.kind != FragmentKind::EmbeddedDocument)
        .filter(|scroll| scroll.scroll_x || scroll.scroll_y)
}

/// Whether a box moves what is in it by more than its place and its scroll
/// offset.
pub(super) fn bends(fragment: &Fragment) -> bool {
    let properties = &fragment.style.properties;
    takes_transform(fragment) && !properties.transform.is_empty()
        || properties.perspective.is_some_and(|depth| depth > 0.0)
        || fragment.sticky.is_some()
}

/// Whether all that a box does to what is in it, besides scrolling, is to move
/// and scale it along the axes. That keeps the bounds of a rect exact.
pub(super) fn resizes(fragment: &Fragment) -> bool {
    let properties = &fragment.style.properties;
    if properties.transform.is_empty()
        || !takes_transform(fragment)
        || properties.has_depth_inside()
        || fragment.sticky.is_some()
    {
        return false;
    }
    let m = own_transform(fragment);
    let others = [
        m.m12, m.m13, m.m14, m.m21, m.m23, m.m24, m.m31, m.m32, m.m34, m.m43,
    ];
    others == [0.0; 10]
        && m.m44 == 1.0
        && [m.m11, m.m22]
            .iter()
            .all(|n| n.is_finite() && n.abs() > 1e-6)
        && [m.m41, m.m42].iter().all(|n| n.is_finite())
}

/// The transform of a box that [`resizes`], in a space that starts at `start`.
fn resize(fragment: &Fragment, start: Point) -> ax::Affine {
    let m = own_transform(fragment);
    let reference = at(start, transform_reference_box(fragment));
    let origin = reference_point(reference, fragment.style.properties.transform_origin);
    let [x, y] = [m.m11, m.m22].map(f64::from);
    let from = |origin: f32, scale: f64, by: f32| f64::from(origin) * (1.0 - scale) + f64::from(by);
    let by = [from(origin.x, x, m.m41), from(origin.y, y, m.m42)];
    ax::Affine::new([x, 0.0, 0.0, y, by[0], by[1]])
}

fn ax_rect(rect: Rect) -> ax::Rect {
    ax::Rect::new(
        rect.origin.x.into(),
        rect.origin.y.into(),
        rect.max_x().into(),
        rect.max_y().into(),
    )
}

/// The edges of nothing, which any others are around.
pub(super) const NOWHERE: [f32; 4] = [
    f32::INFINITY,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::NEG_INFINITY,
];

fn edges(rect: Rect) -> [f32; 4] {
    [rect.origin.x, rect.origin.y, rect.max_x(), rect.max_y()]
}

pub(super) fn edges_rect(edges: [f32; 4]) -> ax::Rect {
    let [x0, y0, x1, y1] = edges.map(f64::from);
    ax::Rect::new(x0, y0, x1, y1)
}

/// The edges around two areas. One without an area does not count.
pub(super) fn surround(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let counts = |edges: [f32; 4]| edges[0] < edges[2] && edges[1] < edges[3];
    match (counts(a), counts(b)) {
        (true, true) => [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ],
        (true, false) => a,
        (false, true) => b,
        (false, false) => NOWHERE,
    }
}

fn at(start: Point, rect: Rect) -> Rect {
    Rect {
        origin: start.offset(rect.origin),
        size: rect.size,
    }
}

fn offset(fragment: &Fragment) -> ax::Vec2 {
    scrolls(fragment).map_or(ax::Vec2::ZERO, |scroll| {
        ax::Vec2::new(scroll.offset.x.into(), scroll.offset.y.into())
    })
}

impl<'a> Places<'a> {
    /// Leaves out the movers that are gone.
    pub fn new(geometry: &'a Geometry<'a>, movers: &[Option<Mover>]) -> Self {
        let resizing = movers.iter().flatten().filter(|mover| mover.resizes);
        let mut places = Self {
            geometry,
            resizing: resizing.map(|mover| mover.fragment).collect(),
            paths: FxHashMap::default(),
            bases: FxHashMap::default(),
            spaces: Vec::with_capacity(movers.len()),
            known: FxHashMap::default(),
        };
        for mover in movers {
            let space = match mover {
                Some(mover) => places.space(mover),
                None => Space {
                    fragment: FragmentId(0),
                    base: None,
                    plain: true,
                    shift: ax::Vec2::ZERO,
                    outer: 0,
                },
            };
            places.spaces.push(space);
        }
        places
    }

    /// The space inside a mover, once the one around it is known.
    fn space(&mut self, mover: &Mover) -> Space {
        let fragment = &self.geometry.tree.nodes[&mover.fragment];
        let Path { base, plain, .. } = self.own(fragment);
        // The offsets of the boxes above a plain one end here, so that a
        // scroll of one of them leaves the nodes in this one alone.
        let shift = if plain {
            self.inside(fragment.id).shift
        } else {
            let outer = self.spaces.get(mover.outer);
            let outer = outer.filter(|outer| outer.base == base);
            outer.map_or(ax::Vec2::ZERO, |outer| outer.shift) + offset(fragment)
        };
        Space {
            fragment: fragment.id,
            base,
            plain,
            shift,
            outer: mover.outer,
        }
    }

    /// The transform of the node that owns a space.
    pub fn transform(&self, space: usize) -> Option<ax::Affine> {
        let inner = self.spaces[space];
        let (base, shift) = match space {
            0 => (None, ax::Vec2::ZERO),
            _ => {
                let outer = self.spaces[inner.outer];
                (outer.base, outer.shift)
            }
        };
        let translate = ax::Affine::translate;
        let transform = if inner.base == base {
            translate(shift - inner.shift)
        } else {
            // Without a detour by the client, a node keeps its transform to
            // the last bit when one above it gets another.
            let own = inner.base.map(|id| self.bases[&id]);
            match own.filter(|own| own.around == base) {
                Some(own) => translate(shift - own.shift) * own.own * translate(-inner.shift),
                None => translate(shift) * self.between(inner.base, base) * translate(-inner.shift),
            }
        };
        (transform != ax::Affine::IDENTITY).then_some(transform)
    }

    /// From each space to the client.
    pub fn clients(&self) -> Vec<ax::Affine> {
        let client = |space: &Space| self.client(space.base) * ax::Affine::translate(-space.shift);
        self.spaces.iter().map(client).collect()
    }

    /// From inside a base to the client.
    fn client(&self, base: Option<FragmentId>) -> ax::Affine {
        base.map_or(ax::Affine::IDENTITY, |id| self.bases[&id].client)
    }

    /// From inside one base to another.
    fn between(&self, from: Option<FragmentId>, to: Option<FragmentId>) -> ax::Affine {
        if from == to {
            return ax::Affine::IDENTITY;
        }
        self.client(to).inverse() * self.client(from)
    }

    fn through(&mut self, around: Path, fragment: &Fragment) -> Path {
        let fixed = fragment.style.stacking.position == PositionKind::Fixed
            && fragment.containing_block == Some(self.geometry.tree.root);
        let around = if fixed {
            Path {
                start: around.start,
                ..START
            }
        } else {
            around
        };
        if around.plain && self.resizing.contains(&fragment.id) {
            if !self.bases.contains_key(&fragment.id) {
                let own = resize(fragment, around.start);
                let base = Base {
                    around: around.base,
                    shift: around.shift,
                    own,
                    client: self.client(around.base) * ax::Affine::translate(-around.shift) * own,
                };
                self.bases.insert(fragment.id, base);
            }
            return Path {
                start: around.start,
                base: Some(fragment.id),
                mover: Some(fragment.id),
                ..START
            };
        }
        Path {
            plain: around.plain && !bends(fragment),
            ..around
        }
    }

    /// The path of what is in a fragment, past its scroll offset.
    fn inside(&mut self, id: FragmentId) -> Path {
        let mut above = Vec::new();
        let mut next = Some(id);
        let mut path = START;
        while let Some(id) = next {
            if let Some(known) = self.paths.get(&id) {
                path = *known;
                break;
            }
            let Some(fragment) = self.geometry.tree.nodes.get(&id) else {
                break;
            };
            above.push(fragment);
            next = fragment.parent;
        }
        for fragment in above.into_iter().rev() {
            path = self.through(path, fragment);
            if fragment.kind == FragmentKind::Group {
                path.start = FragmentTree::inside(path.start, fragment);
            }
            if scrolls(fragment).is_some() {
                path.shift += offset(fragment);
                path.mover = Some(fragment.id);
            }
            self.paths.insert(fragment.id, path);
        }
        path
    }

    /// The path of a fragment's own box.
    fn own(&mut self, fragment: &Fragment) -> Path {
        let around = fragment.parent.map_or(START, |id| self.inside(id));
        self.through(around, fragment)
    }

    /// Whether only scroll offsets are between `space` and what is in a
    /// fragment.
    pub fn plain(&mut self, space: usize, fragment: FragmentId) -> bool {
        let path = self.inside(fragment);
        path.plain && path.base == self.spaces[space].base
    }

    /// Whether bounds in `space` stay the same when anything scrolls or gets
    /// another transform, for the box of a fragment or what is `inside` it.
    pub fn steady(&mut self, space: usize, fragment: &Fragment, inside: bool) -> bool {
        let path = if inside {
            self.inside(fragment.id)
        } else {
            self.own(fragment)
        };
        let space = &self.spaces[space];
        path.plain && space.plain && path.base == space.base && path.mover == Some(space.fragment)
    }

    /// Whether a space is that of a box that resizes. Its node is in it too.
    pub fn resizes(&self, space: usize) -> bool {
        self.spaces[space].base == Some(self.spaces[space].fragment)
    }

    /// [`Self::steady`] for the parts of an element.
    pub fn all_steady(&mut self, space: usize, areas: &[Area<'_>]) -> bool {
        areas
            .iter()
            .all(|area| self.steady(space, area.fragment, area.inside))
    }

    /// The parts of an element. An inline box also has the blocks in it.
    pub fn areas(&self, owner: NodeId, parts: &crate::table::Parts) -> Vec<Area<'a>> {
        match parts.get(&owner) {
            Some(&(table, rect)) => {
                vec![Area::own(&self.geometry.tree.nodes[&table], rect)]
            }
            None => self.geometry.placed_areas(owner),
        }
    }

    /// The bounds of an element.
    pub fn element(
        &mut self,
        space: usize,
        owner: NodeId,
        parts: &crate::table::Parts,
    ) -> ax::Rect {
        if let Some(bounds) = self.known.get(&owner) {
            return *bounds;
        }
        self.rects(space, &self.areas(owner, parts))
    }

    /// The left, top, right and bottom edges of a steady part.
    pub fn edges(&mut self, area: &Area<'_>) -> [f32; 4] {
        let start = self.path(area).start;
        edges(at(start, area.rect))
    }

    fn path(&mut self, area: &Area<'_>) -> Path {
        match area.inside {
            true => self.inside(area.fragment.id),
            false => self.own(area.fragment),
        }
    }

    /// The bounds in `space` of parts in the spaces of their fragments, empty
    /// at its start without any.
    pub fn rects(&mut self, space: usize, areas: &[Area<'_>]) -> ax::Rect {
        let geometry = self.geometry;
        let Space { base, shift, .. } = self.spaces[space];
        let paths: Vec<_> = areas.iter().map(|area| self.path(area)).collect();
        let Some(first) = paths.first() else {
            return ax::Rect::ZERO;
        };
        let same = |p: &Path| p.plain && p.base == base && p.shift == first.shift;
        let placed = paths.iter().zip(areas);
        if paths.iter().all(same) {
            let placed = placed.map(|(path, area)| edges(at(path.start, area.rect)));
            let only = placed.clone().next().expect("a first part");
            let all = placed.fold(NOWHERE, surround);
            let all = if all == NOWHERE { only } else { all };
            return edges_rect(all) + (shift - first.shift);
        }
        let placed: Vec<_> = placed
            .map(|(path, area)| {
                let rect = if path.plain {
                    ax_rect(at(path.start, area.rect)) - path.shift
                } else {
                    ax_rect(geometry.rect_within(area.fragment, area.outer(), path.base))
                };
                let to = self.between(path.base, base);
                to.transform_rect_bbox(rect)
            })
            .collect();
        // One without an area counts only by itself.
        let areas = placed.iter().copied().filter(|rect| !rect.is_empty());
        areas.reduce(|a, b| a.union(b)).unwrap_or(placed[0]) + shift
    }

    /// Places a run of the text in a fragment, from where the text starts.
    pub fn run(
        &mut self,
        space: usize,
        fragment: &Fragment,
        origin: Point,
        rect: Rect,
    ) -> RunPlace {
        let geometry = self.geometry;
        let Space { base, shift, .. } = self.spaces[space];
        let path = self.inside(fragment.id);
        let mut rect = at(path.start, at(origin, rect));
        if path.plain && path.base == base {
            return RunPlace {
                bounds: ax_rect(rect) + (shift - path.shift),
                transform: None,
                scale: 1.0,
            };
        }
        let to = ax::Affine::translate(shift) * self.between(path.base, base);
        let own = if path.plain {
            Some(ax::Affine::translate(-path.shift))
        } else {
            if let Some(scroll) = scrolls(fragment) {
                rect.origin.x -= scroll.offset.x;
                rect.origin.y -= scroll.offset.y;
            }
            let m = geometry.document_plane(fragment, path.base);
            (m.m14 == 0. && m.m24 == 0. && m.m44 > 0.).then(|| {
                ax::Affine::new(
                    [m.m11, m.m12, m.m21, m.m22, m.m41, m.m42].map(|n| f64::from(n / m.m44)),
                )
            })
        };
        if let Some(own) = own {
            let transform = to * own;
            return RunPlace {
                bounds: ax_rect(rect),
                transform: (transform != ax::Affine::IDENTITY).then_some(transform),
                scale: 1.0,
            };
        }
        let bounds = geometry.document_rect(fragment, rect, path.base);
        let bounds = to.transform_rect_bbox(ax_rect(bounds));
        RunPlace {
            bounds,
            transform: None,
            scale: if rect.size.width > 0. {
                (bounds.width() / f64::from(rect.size.width)) as f32
            } else {
                1.
            },
        }
    }
}
