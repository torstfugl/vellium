// SPDX-License-Identifier: MIT
//! The scaled text and images near the screen. The text in each group is kept in the
//! group's own space, so that a group or a transform around it that moves takes
//! no walk through what is below. An out-of-flow box keeps its text too, so
//! that a change in one takes no walk through those beside it.

use rustc_hash::FxHashMap;
use vellium_types::{
    Point, Rect,
    fragment::{
        BackgroundImage, Fragment, FragmentContent, FragmentId, FragmentKind, FragmentTree,
        FragmentsSeen, PositionKind,
    },
};

use super::{Near, View, negative};

/// How the view of a unit leads to that of something in it.
#[derive(Clone, Copy, Debug, Default)]
struct Way {
    scrolled: Point,
    /// It needs the view that the whole space has, as an out-of-flow box is
    /// between, which need not scroll with what is around it.
    whole: bool,
    /// It can be anywhere.
    lost: bool,
}

impl Way {
    /// Past a box that is not a unit itself.
    fn into_box(self, fragment: &Fragment) -> Self {
        let out = is_out_of_flow(fragment);
        Self {
            whole: self.whole || out,
            lost: self.lost
                || fragment.sticky.is_some()
                || out && self.scrolled != Point::default(),
            ..self
        }
    }

    /// To what is in a box.
    fn inside(self, fragment: &Fragment) -> Self {
        let offset = fragment.scroll.as_ref().map(|scroll| scroll.offset);
        Self {
            scrolled: self.scrolled.offset(offset.unwrap_or_default()),
            lost: self.lost || fragment.style.properties.perspective.is_some(),
            ..self
        }
    }

    fn of(self, view: Option<View>, whole: Option<View>) -> Option<View> {
        view.filter(|_| !self.lost && (!self.whole || view == whole))
            .map(|view| view.moved(negative(self.scrolled)))
    }
}

/// Something in a unit, with its rect in it.
#[derive(Clone, Copy, Debug)]
enum What {
    Text(Rect),
    Image(Rect),
    Unit,
}

#[derive(Debug)]
struct Item {
    id: FragmentId,
    what: What,
    way: Way,
}

/// What [`Units::find`] found, a text with where its space starts.
pub(super) enum Found {
    Text(FragmentId, Point),
    Image(FragmentId),
}

/// Whether a box draws an image, itself or behind its content.
fn draws_image(fragment: &Fragment) -> bool {
    matches!(fragment.content, FragmentContent::Image { .. })
        || crate::resources::image_layers(&fragment.style)
            .any(|layer| matches!(layer.image, BackgroundImage::Image(_)))
        || (fragment.style.box_paint.border_image.iter())
            .any(|border| matches!(border.image, BackgroundImage::Image(_)))
}

/// A group, an out-of-flow box or a box with a transform that scales, without
/// the units in it.
#[derive(Debug)]
struct Unit {
    /// Where its space starts in the one around it.
    start: Point,
    ink: Option<Rect>,
    way: Way,
    top_layer: bool,
    /// Its own box, if that draws an image.
    image: Option<Rect>,
    /// Listed once the unit is near.
    items: Option<Box<[Item]>>,
}

fn is_out_of_flow(fragment: &Fragment) -> bool {
    let position = fragment.style.stacking.position;
    matches!(position, PositionKind::Absolute | PositionKind::Fixed)
}

/// Whether a fragment that is no space is a unit.
fn is_unit(fragment: &Fragment) -> bool {
    fragment.kind == FragmentKind::Group || is_out_of_flow(fragment)
}

fn is_in_top_layer(fragment: &Fragment) -> bool {
    fragment.style.stacking.top_layer_order.is_some()
}

impl Unit {
    fn of(fragment: &Fragment) -> Self {
        let group = fragment.kind == FragmentKind::Group;
        Self {
            start: if group {
                FragmentTree::inside(Point::default(), fragment)
            } else {
                Point::default()
            },
            ink: fragment.ink_overflow(),
            way: Way::default().into_box(fragment),
            top_layer: is_in_top_layer(fragment),
            image: draws_image(fragment).then_some(fragment.border_box),
            items: None,
        }
    }
}

/// Lists what is in a unit, without what is in the spaces inside it.
fn items(
    tree: &FragmentTree,
    unit: &Fragment,
    is_space: &impl Fn(FragmentId) -> bool,
) -> Box<[Item]> {
    let mut items = Vec::new();
    let mut pending = vec![(unit, Way::default().inside(unit))];
    while let Some((around, way)) = pending.pop() {
        for &id in &around.children {
            let Some(fragment) = tree.nodes.get(&id).filter(|_| !is_space(id)) else {
                continue;
            };
            if is_unit(fragment) {
                let what = What::Unit;
                items.push(Item { id, what, way });
                continue;
            }
            if is_in_top_layer(fragment) {
                continue;
            }
            let way = way.into_box(fragment);
            if matches!(fragment.content, FragmentContent::Text(_)) {
                let what = What::Text(fragment.border_box);
                items.push(Item { id, what, way });
            } else if draws_image(fragment) {
                let what = What::Image(fragment.border_box);
                items.push(Item { id, what, way });
            }
            pending.push((fragment, way.inside(fragment)));
        }
    }
    items.into()
}

/// The units that were near the screen so far.
#[derive(Debug, Default)]
pub(super) struct Units {
    units: FxHashMap<FragmentId, Unit>,
    seen: FragmentsSeen,
}

impl Units {
    /// Forgets all units, as after a box became a space or stopped to be one.
    pub fn clear(&mut self) {
        self.units.clear();
    }

    /// Leaves out changes that a unit does not depend on.
    pub fn skip_changes(&mut self, tree: &FragmentTree) {
        self.seen = tree.nodes.seen();
    }

    /// Forgets the units with a changed fragment.
    pub fn follow(&mut self, tree: &FragmentTree, is_space: impl Fn(FragmentId) -> bool) {
        let Some(changes) = tree.nodes.changes_since(self.seen) else {
            self.units.clear();
            self.seen = tree.nodes.seen();
            return;
        };
        let is_unit = |fragment: &Fragment| is_unit(fragment) || is_space(fragment.id);
        for id in changes {
            let known = self.units.remove(id).is_some();
            let Some(fragment) = tree.nodes.get(id) else {
                continue;
            };
            // The unit around it knows it only by its ID.
            if known && is_unit(fragment) {
                continue;
            }
            let mut parent = fragment.parent;
            while let Some(around) = parent.and_then(|id| tree.nodes.get(&id)) {
                if is_unit(around) {
                    self.units.remove(&around.id);
                    break;
                }
                parent = around.parent;
            }
        }
        self.seen = tree.nodes.seen();
    }

    /// Finds the text below a space and the images in it that show in `reach`,
    /// without those in the spaces inside it. The space starts at `origin` in the document.
    pub fn find(
        &mut self,
        tree: &FragmentTree,
        (space, view, origin): (FragmentId, Option<View>, Point),
        reach: Rect,
        is_space: impl Fn(FragmentId) -> bool,
        mut found: impl FnMut(Found),
    ) {
        let shows = |view: Option<View>, origin: Point, rect: Rect| {
            let origin = origin.offset(rect.origin);
            view.is_none_or(|view| view.shows(Rect { origin, ..rect }, reach))
        };
        let mut pending = vec![(space, view, origin)];
        while let Some((id, mut inner, origin)) = pending.pop() {
            let unit = match self.units.entry(id) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let Some(fragment) = tree.nodes.get(&id) else {
                        continue;
                    };
                    entry.insert(Unit::of(fragment))
                }
            };
            if id != space {
                if unit.top_layer {
                    continue;
                }
                inner = unit.way.of(inner, view);
            }
            let origin = origin.offset(unit.start);
            if unit.ink.is_some_and(|ink| !shows(inner, origin, ink)) {
                continue;
            }
            if unit.image.is_some_and(|rect| shows(inner, origin, rect)) {
                found(Found::Image(id));
            }
            let items = unit
                .items
                .get_or_insert_with(|| items(tree, &tree.nodes[&id], &is_space));
            for item in items {
                let inner = item.way.of(inner, view);
                match item.what {
                    What::Text(rect) if shows(inner, origin, rect) => {
                        found(Found::Text(item.id, origin));
                    }
                    What::Image(rect) if shows(inner, origin, rect) => {
                        found(Found::Image(item.id));
                    }
                    What::Text(_) | What::Image(_) => {}
                    What::Unit => pending.push((item.id, inner, origin)),
                }
            }
        }
    }
}

/// How the text near the screen differs from that of the last time.
#[derive(Debug, Default)]
pub(crate) struct NearChanges {
    /// The new texts, and those with another place or scale.
    pub added: Vec<Near>,
    pub gone: Vec<FragmentId>,
}

impl NearChanges {
    pub(super) fn between(old: &[Near], new: &[Near]) -> Self {
        let same = |(a, b): &(&Near, &Near)| a == b;
        let start = old.iter().zip(new).take_while(same).count();
        let (old, new) = (&old[start..], &new[start..]);
        let end = old.iter().rev().zip(new.iter().rev());
        let end = end.take_while(same).count();
        let (old, new) = (&old[..old.len() - end], &new[..new.len() - end]);
        let mut left: FxHashMap<_, _> = old.iter().map(|near| (near.id, near)).collect();
        let added = new
            .iter()
            .filter(|near| left.remove(&near.id) != Some(near));
        Self {
            added: added.copied().collect(),
            gone: left.into_keys().collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.gone.is_empty()
    }
}
