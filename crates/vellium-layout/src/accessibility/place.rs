// SPDX-License-Identifier: MIT
//! Where the nodes of the accessibility tree are. A node that owns a scroll
//! container moves its subtree by a transform, so the bounds below it stay
//! as they are while it scrolls.
use std::collections::HashMap;

use vellium_types::{
    NodeId, Point, Rect,
    a11y::accesskit as ax,
    fragment::{DisplayKind, Fragment, FragmentId, FragmentKind, FragmentTree, PositionKind},
};

use crate::query::{Geometry, bounding};

/// A scroll container with a node of its own. The first is the viewport,
/// whose node is the document's.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scroller {
    pub owner: NodeId,
    pub fragment: FragmentId,
    /// The scroll container around its node, itself for the viewport.
    pub outer: usize,
}

/// How a fragment's geometry reaches the client: moved by the scroll offsets
/// above it, or in a way that only its transform tells.
#[derive(Clone, Copy, Debug)]
struct Path {
    /// The origin of the space it is in, from the groups above it.
    start: Point,
    plain: bool,
    shift: ax::Vec2,
    scroller: Option<FragmentId>,
}

const START: Path = Path {
    start: Point { x: 0.0, y: 0.0 },
    plain: true,
    shift: ax::Vec2::ZERO,
    scroller: None,
};

struct Space {
    fragment: FragmentId,
    plain: bool,
    /// What the transforms from here to the document's node take away.
    shift: ax::Vec2,
    outer: ax::Vec2,
}

/// Places geometry in the spaces of the scroll containers, as they are now.
pub(crate) struct Places<'a> {
    pub geometry: &'a Geometry<'a>,
    paths: HashMap<FragmentId, Path>,
    spaces: Vec<Space>,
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
    let transforms =
        fragment.style.stacking.display != DisplayKind::Inline || fragment.kind.is_replaced();
    transforms && !properties.transform.is_empty()
        || properties.perspective.is_some_and(|depth| depth > 0.0)
        || fragment.sticky.is_some()
}

fn ax_rect(rect: Rect) -> ax::Rect {
    ax::Rect::new(
        rect.origin.x.into(),
        rect.origin.y.into(),
        rect.max_x().into(),
        rect.max_y().into(),
    )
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
    /// Leaves out the scroll containers that are gone.
    pub fn new(geometry: &'a Geometry<'a>, scrollers: &[Option<Scroller>]) -> Self {
        let mut places = Self {
            geometry,
            paths: HashMap::new(),
            spaces: Vec::with_capacity(scrollers.len()),
        };
        for scroller in scrollers {
            match scroller {
                Some(scroller) => places.add(scroller),
                None => places.spaces.push(Space {
                    fragment: FragmentId(0),
                    plain: true,
                    shift: ax::Vec2::ZERO,
                    outer: ax::Vec2::ZERO,
                }),
            }
        }
        places
    }

    /// Adds the space inside a scroll container, after the one around it.
    fn add(&mut self, scroller: &Scroller) {
        let fragment = &self.geometry.tree.nodes[&scroller.fragment];
        let outer = self
            .spaces
            .get(scroller.outer)
            .map_or(ax::Vec2::ZERO, |space| space.shift);
        let plain = self.own(fragment).plain;
        // The offsets of the boxes above a plain one end here, so that a
        // scroll of one of them leaves the nodes in this one alone.
        let shift = if plain {
            self.inside(fragment.id).shift
        } else {
            outer + offset(fragment)
        };
        self.spaces.push(Space {
            fragment: fragment.id,
            plain,
            shift,
            outer,
        });
    }

    /// The transform of the node that owns a space.
    pub fn transform(&self, space: usize) -> Option<ax::Affine> {
        let Space { shift, outer, .. } = self.spaces[space];
        (shift != outer).then(|| ax::Affine::translate(outer - shift))
    }

    /// From a space to the client.
    pub fn shift(&self, space: usize) -> ax::Vec2 {
        self.spaces[space].shift
    }

    fn through(&self, around: Path, fragment: &Fragment) -> Path {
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
                path.scroller = Some(fragment.id);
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

    /// Whether what is in a fragment is only moved by scroll offsets.
    pub fn plain(&mut self, fragment: FragmentId) -> bool {
        self.inside(fragment).plain
    }

    /// Whether bounds in `space` stay the same when anything scrolls, for
    /// the box of a fragment or what is `inside` it.
    pub fn steady(&mut self, space: usize, fragment: &Fragment, inside: bool) -> bool {
        let path = if inside {
            self.inside(fragment.id)
        } else {
            self.own(fragment)
        };
        let space = &self.spaces[space];
        path.plain && space.plain && path.scroller == Some(space.fragment)
    }

    /// [`Self::steady`] for the boxes of an element.
    pub fn steady_element(
        &mut self,
        space: usize,
        owner: NodeId,
        parts: &crate::table::Parts,
    ) -> bool {
        let geometry = self.geometry;
        if let Some((table, _)) = parts.get(&owner) {
            return self.steady(space, &geometry.tree.nodes[table], false);
        }
        geometry
            .boxes(owner)
            .all(|fragment| self.steady(space, fragment, false))
    }

    /// The bounds of an element.
    pub fn element(
        &mut self,
        space: usize,
        owner: NodeId,
        parts: &crate::table::Parts,
    ) -> ax::Rect {
        let geometry = self.geometry;
        if let Some(&(table, rect)) = parts.get(&owner) {
            return self.rects(space, &[(&geometry.tree.nodes[&table], rect)]);
        }
        let boxes: Vec<_> = geometry.boxes(owner).map(|f| (f, f.border_box)).collect();
        self.rects(space, &boxes)
    }

    /// The bounds in `space` of rects in the spaces of their fragments, empty
    /// at its start without any.
    pub fn rects(&mut self, space: usize, rects: &[(&Fragment, Rect)]) -> ax::Rect {
        let geometry = self.geometry;
        let shift = self.spaces[space].shift;
        let paths: Vec<_> = rects.iter().map(|(f, _)| self.own(f)).collect();
        match paths.first() {
            None => ax::Rect::ZERO,
            Some(first) if paths.iter().all(|p| p.plain && p.shift == first.shift) => {
                let placed = |(path, (_, rect)): (&Path, &(_, Rect))| at(path.start, *rect);
                ax_rect(bounding(paths.iter().zip(rects).map(placed))) + (shift - first.shift)
            }
            _ => {
                ax_rect(bounding(
                    rects.iter().map(|(f, r)| geometry.client_rect(f, *r)),
                )) + shift
            }
        }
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
        let shift = self.spaces[space].shift;
        let path = self.inside(fragment.id);
        let start = self.own(fragment).start;
        let mut rect = at(start, at(origin, rect));
        if path.plain {
            return RunPlace {
                bounds: ax_rect(rect) + (shift - path.shift),
                transform: None,
                scale: 1.0,
            };
        }
        if let Some(scroll) = scrolls(fragment) {
            rect.origin.x -= scroll.offset.x;
            rect.origin.y -= scroll.offset.y;
        }
        let m = geometry.document_plane(fragment);
        if m.m14 == 0. && m.m24 == 0. && m.m44 > 0. {
            let transform = ax::Affine::translate(shift)
                * ax::Affine::new(
                    [m.m11, m.m12, m.m21, m.m22, m.m41, m.m42].map(|n| f64::from(n / m.m44)),
                );
            return RunPlace {
                bounds: ax_rect(rect),
                transform: (transform != ax::Affine::IDENTITY).then_some(transform),
                scale: 1.0,
            };
        }
        let bounds = geometry.document_rect(fragment, rect);
        RunPlace {
            bounds: ax_rect(bounds) + shift,
            transform: None,
            scale: if rect.size.width > 0. {
                bounds.size.width / rect.size.width
            } else {
                1.
            },
        }
    }
}
