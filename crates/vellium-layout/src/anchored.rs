// SPDX-License-Identifier: MIT
//! CSS anchor positioning: out-of-flow boxes that go beside other boxes, their
//! anchors (<https://drafts.csswg.org/css-anchor-position-1/>).
//!
//! The box that contains such a box finds its anchors when all that comes
//! before it has a place. A box that is an anchor can move later without a new
//! layout of that container. So each anchor and the boxes around it, up to the
//! container, are watched, and `settle_anchors` has the container place the box
//! again when one of them moved.
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};
use style::{
    Atom,
    computed_values::visibility::T as Visibility,
    logical_geometry::{LogicalAxis, PhysicalSide, WritingMode},
    values::{
        DashedIdent,
        computed::{Length, length_percentage::AnchorQuery, position::AnchorSide},
        generics::{
            length::{AnchorSizeKeyword, GenericAnchorSizeFunction},
            position::{AnchorSideKeyword, GenericAnchorSide},
        },
        specified::{
            align::AlignFlags,
            box_::{DisplayInside, DisplayOutside},
            position::{
                PositionAnchorKeyword, PositionAreaKeyword, PositionAreaTrack, PositionTryOrder,
                PositionVisibility,
            },
        },
    },
};
use taffy::{
    AlignItems, AnchoredPlace, AxisStaticPosition, BoxSizing, Dimension, Direction,
    LengthPercentageAuto, MaybeResolve, OofCandidate, OofPositioningArea, Overflow, Point, Rect,
    Size, prelude::TaffyAuto,
};
use vellium_mirror::{Document, LayoutChanges};
use vellium_types::{
    NodeId,
    fragment::{Edges, FragmentKind},
};

use crate::{
    Css, Id,
    boxes::Principals,
    css::{Calcs, item_alignment, paint_containment, stylo},
    paint::effects::transformed,
    reach::{is_transformed, moved, scrolls},
    tree::{BoxNode, BoxTree, Boxes, Content},
};

type Style = taffy::Style<Atom>;

/// What a box has whose place depends on anchors, or which has fallbacks.
#[derive(Debug)]
pub(crate) struct Anchored {
    /// Its computed style and those of its fallbacks.
    options: Vec<(Css, Placing)>,
    /// The style that the box has for its place, but only while it is laid out.
    /// All else, such as its static position, goes by its own style.
    placed: Option<Placing>,
    /// Its own style in the meantime.
    own: Option<Placing>,
    /// The element that is its anchor without a name.
    implicit: Option<Named>,
    /// The elements around it, and itself, with `anchor-scope`, inner ones first.
    scopes: Vec<NodeId>,
    /// The anchors it asked for when it was last placed, and where they were.
    found: Vec<(Wanted, Option<Rect<f32>>)>,
    /// Which of the options it was last placed with.
    chosen: usize,
    /// The one that the last update left it with, which it keeps for as long as
    /// it fits.
    kept: Option<usize>,
    /// Whether it is beside its default anchor or centered on it, and so goes out
    /// of sight with it.
    beside: bool,
    /// Whether it goes by an anchor that is not there.
    lacks: bool,
    /// Whether it sticks out of its area with every option.
    sticks_out: bool,
    /// Whether nothing shows of it, as `position-visibility` can have it.
    pub hidden: bool,
    /// The inline elements around it that have a name.
    around: Vec<NodeId>,
    /// The shadow tree whose names it knows, or the document.
    tree: Option<NodeId>,
    /// Whether its container came to it through another out-of-flow box, after
    /// those that are its own.
    is_late: bool,
    /// The size of the area that it is in.
    pub area: Option<Size<f32>>,
    /// The insets that it has, where they are not `auto`.
    pub insets: Rect<Option<f32>>,
    /// The boxes that move its anchors.
    watched: Vec<Watched>,
    /// The names that it asked for, each with the elements it was for.
    asked: Vec<(Atom, Reach)>,
    /// What its place came from.
    basis: Option<Basis>,
}

/// A box that moves an anchor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Watched {
    id: Id,
    /// Whether its size does so too.
    sized: bool,
}

/// What the place of a box comes from, but for the anchors.
#[derive(Clone, Debug, PartialEq)]
struct Basis {
    at: Point<AxisStaticPosition>,
    own: Placing,
    areas: [(OofPositioningArea, Rect<f32>); 2],
    flow: Rect<f32>,
    direction: Direction,
    overflow: Point<Overflow>,
    gutter: Edges<f32>,
    place: AnchoredPlace,
}

/// An anchor that a box asks for: one with a name, or the one without.
#[derive(Clone, Debug, PartialEq)]
struct Wanted {
    name: Option<Atom>,
    /// Whether it is the default anchor, which the box follows where it scrolls.
    /// It goes by the others as if nothing were scrolled.
    follows: bool,
}

/// The part of a style that `@position-try` can change.
#[derive(Clone, Debug, PartialEq)]
struct Placing {
    inset: Rect<LengthPercentageAuto>,
    margin: Rect<LengthPercentageAuto>,
    size: Size<Dimension>,
    min_size: Size<LengthPercentageAuto>,
    max_size: Size<LengthPercentageAuto>,
    justify_self: Option<AlignItems>,
    align_self: Option<AlignItems>,
}

impl Placing {
    fn of(style: &Style) -> Self {
        Self {
            inset: style.inset,
            margin: style.margin,
            size: style.size,
            min_size: style.min_size,
            max_size: style.max_size,
            justify_self: style.justify_self,
            align_self: style.align_self,
        }
    }

    fn give(&self, style: &mut Style) {
        style.inset = self.inset;
        style.margin = self.margin;
        style.size = self.size;
        style.min_size = self.min_size;
        style.max_size = self.max_size;
        style.justify_self = self.justify_self;
        style.align_self = self.align_self;
    }

    /// Takes the room of scrollbars off the sizes that are not those in `own`,
    /// which leave it out already.
    fn leave_out(&mut self, gutter: Size<f32>, own: &Self, area: Size<f32>, calcs: &Calcs) {
        let resolve = |calc, basis| calcs.resolve(calc, basis);
        let size = [
            (
                &mut self.size.width,
                own.size.width,
                area.width,
                gutter.width,
            ),
            (
                &mut self.size.height,
                own.size.height,
                area.height,
                gutter.height,
            ),
        ];
        for (size, own, basis, gutter) in size {
            let length: Option<f32> = size.maybe_resolve(Some(basis), resolve);
            if *size != own
                && let Some(length) = length
            {
                *size = Dimension::length((length - gutter).max(0.0));
            }
        }
        let [min, max] = [
            (&mut self.min_size, own.min_size),
            (&mut self.max_size, own.max_size),
        ];
        for (limits, own) in [min, max] {
            let limits = [
                (&mut limits.width, own.width, area.width, gutter.width),
                (&mut limits.height, own.height, area.height, gutter.height),
            ];
            for (limit, own, basis, gutter) in limits {
                if *limit != own
                    && let Some(length) = limit.resolve_to_option(basis, resolve)
                {
                    *limit = LengthPercentageAuto::length((length - gutter).max(0.0));
                }
            }
        }
    }

    /// Takes over what `new` has other than `old`.
    fn overlay(&mut self, old: &Self, new: &Self) {
        macro_rules! take {
            ($($name:ident),+) => {
                $(if new.$name != old.$name {
                    self.$name = new.$name;
                })+
            };
        }
        take!(
            inset,
            margin,
            size,
            min_size,
            max_size,
            justify_self,
            align_self
        );
    }
}

/// An element that is an anchor.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Named {
    /// Its box, or the paragraph that an inline one is in.
    id: Id,
    owner: NodeId,
    part: Part,
}

/// Which box of an element is an anchor.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Part {
    Itself,
    Before,
    After,
}

impl Named {
    /// Whether both are parts of one element.
    fn is_same(self, other: Self) -> bool {
        self.owner == other.owner && self.part == other.part
    }

    /// Comparing those of two in one tree gives their order.
    fn place(self, document: &Document) -> Vec<u32> {
        let mut path = document.tree_path(self.owner);
        for place in &mut path {
            *place += 1;
        }
        match self.part {
            Part::Itself => {}
            Part::Before => path.push(0),
            Part::After => path.push(u32::MAX),
        }
        path
    }
}

/// The inline boxes that are anchors in a paragraph, while that is being laid
/// out and does not have them.
#[derive(Debug)]
pub(crate) struct PlacingInline {
    pub paragraph: Id,
    pub anchors: Vec<(NodeId, Rect<f32>)>,
}

/// For whom an anchor name is: the element that limits it with `anchor-scope`,
/// and the shadow tree, or the document.
type Reach = (Option<NodeId>, Option<NodeId>);

/// The elements with one anchor name.
#[derive(Debug, Default)]
struct Bearers {
    all: FxHashMap<Named, Reach>,
    groups: FxHashMap<Reach, Group>,
    /// What changed since the last layout.
    added: FxHashSet<Named>,
    gone: FxHashSet<Named>,
}

/// Those that the same boxes can find.
#[derive(Debug, Default)]
struct Group {
    /// In the order of the document.
    sorted: Vec<Named>,
    /// The boxes that asked for the name.
    askers: FxHashSet<Id>,
}

/// What scrolling moves.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Shifted {
    /// All that is in the box of an element.
    Inside(NodeId),
    /// The sticky box of an element.
    Sticky(NodeId),
}

/// Which boxes are anchors, and which have some.
#[derive(Debug, Default)]
pub(crate) struct Anchors {
    /// The boxes whose place depends on others.
    users: FxHashSet<Id>,
    names: FxHashMap<Atom, Bearers>,
    /// The boxes that depend on where a box is.
    watchers: FxHashMap<Id, FxHashSet<Id>>,
    /// Those that depend on its size.
    sized: FxHashMap<Id, FxHashSet<Id>>,
    /// The watched boxes that moved since the last layout.
    moved: Vec<Id>,
    /// The names with other elements than at the last one, and the new boxes.
    new_names: FxHashSet<Atom>,
    new_users: Vec<Id>,
    /// The elements that limit names.
    /// Each with how many boxes it has.
    scopes: FxHashMap<NodeId, (Css, usize)>,
    /// Those that had a box less since the last layout, as they were before, and
    /// those that are new.
    old_scopes: FxHashMap<NodeId, Css>,
    new_scopes: Vec<NodeId>,
    /// The boxes that have an anchor without a name.
    implicit: FxHashSet<Id>,
    /// How far the content of scrolled boxes and sticky boxes are from where the
    /// layout has them.
    shifts: FxHashMap<Shifted, vellium_types::Point>,
    /// The boxes that this update placed, or whose anchors moved in it.
    placed: Vec<Id>,
    /// The fallbacks that boxes had which this update built again.
    remembered: FxHashMap<(NodeId, u8), (Css, usize)>,
    /// The paragraph that places boxes against an inline box in it.
    pub placing: Option<PlacingInline>,
    /// The elements that got a box in the top layer, and can have left it.
    layered: FxHashSet<NodeId>,
    /// The place of those that are in it.
    top_layer: FxHashMap<NodeId, u32>,
}

/// Whether the place of an out-of-flow box depends on others, or it has fallbacks.
pub(crate) fn is_anchored(css: &Css) -> bool {
    use stylo::{InsetVal, MarginVal, MaxSize, Size};
    let pos = css.get_position();
    let box_ = css.get_box();
    if !matches!(
        box_.position,
        stylo::Position::Absolute | stylo::Position::Fixed
    ) {
        return false;
    }
    let margin = css.get_margin();
    let inset = |value: &InsetVal| !matches!(value, InsetVal::LengthPercentage(_) | InsetVal::Auto);
    let size = |value: &Size| {
        matches!(
            value,
            Size::AnchorSizeFunction(_) | Size::AnchorContainingCalcFunction(_)
        )
    };
    let max = |value: &MaxSize| {
        matches!(
            value,
            MaxSize::AnchorSizeFunction(_) | MaxSize::AnchorContainingCalcFunction(_)
        )
    };
    let edge =
        |value: &MarginVal| !matches!(value, MarginVal::LengthPercentage(_) | MarginVal::Auto);
    !matches!(
        pos.position_anchor.value,
        PositionAnchorKeyword::Normal | PositionAnchorKeyword::None
    ) || !pos.position_area.is_none()
        || !pos.position_try_fallbacks.value.is_none()
        || pos.justify_self.0.value() == AlignFlags::ANCHOR_CENTER
        || pos.align_self.0.value() == AlignFlags::ANCHOR_CENTER
        || [&pos.left, &pos.right, &pos.top, &pos.bottom]
            .into_iter()
            .any(inset)
        || [&pos.width, &pos.height, &pos.min_width, &pos.min_height]
            .into_iter()
            .any(size)
        || [&pos.max_width, &pos.max_height].into_iter().any(max)
        || [
            &margin.margin_left,
            &margin.margin_right,
            &margin.margin_top,
            &margin.margin_bottom,
        ]
        .into_iter()
        .any(edge)
}

/// Whether an element is an anchor by name.
pub(crate) fn has_anchor_name(css: &Css) -> bool {
    !css.get_box().anchor_name.value.0.is_empty()
}

fn is_generated(node: &BoxNode) -> bool {
    matches!(node.kind, FragmentKind::Before | FragmentKind::After)
}

/// Whether an element limits names to what is in it.
fn limits_names(css: &Css) -> bool {
    !css.get_box().anchor_scope.value.is_none()
}

/// Whether an inline element needs a place of its own for its anchors.
pub(crate) fn is_noted(css: &Css) -> bool {
    has_anchor_name(css) || limits_names(css)
}

/// Whether an element keeps the anchors in it with a name to those in it.
fn limits_name(css: &Css, name: &Atom) -> bool {
    css.get_box().anchor_scope.value.contains(name)
}

impl Anchored {
    pub fn new(options: impl Iterator<Item = (Css, Style)>) -> Self {
        Self {
            options: options
                .map(|(css, style)| (css, Placing::of(&style)))
                .collect(),
            placed: None,
            own: None,
            implicit: None,
            scopes: Vec::new(),
            around: Vec::new(),
            tree: None,
            area: None,
            found: Vec::new(),
            chosen: 0,
            kept: None,
            beside: false,
            lacks: false,
            sticks_out: false,
            hidden: false,
            is_late: false,
            insets: Rect {
                left: None,
                right: None,
                top: None,
                bottom: None,
            },
            watched: Vec::new(),
            asked: Vec::new(),
            basis: None,
        }
    }

    /// Whether what is in the box decides which style it has.
    pub fn has_fallbacks(&self) -> bool {
        self.options.len() > 1
    }
}

impl Anchors {
    /// The elements that a box brings with a name or a limit for some, its own or
    /// those of inline boxes in it.
    fn named(id: Id, node: &BoxNode) -> impl Iterator<Item = (&Css, Named)> {
        // An inline element has its place from the line, not from its edges.
        let has_place = !matches!(
            node.content,
            Content::Inline(_) | Content::InlineEdge(_) | Content::InlineMark(_)
        );
        let own = node.css.as_ref().filter(|_| has_place && !node.anonymous);
        let inline = match &node.content {
            Content::Inline(inline) => &*inline.relatives,
            _ => &[],
        };
        let inline = inline.iter().map(|relative| &relative.mover);
        // A block in an inline box is a part of that.
        let inline = inline
            .chain(&node.movers)
            .map(|mover| (&mover.css, mover.owner));
        own.map(|css| (css, node.owner))
            .into_iter()
            .chain(inline)
            .filter(|(css, _)| is_noted(css))
            .map(move |(css, owner)| {
                let part = match node.kind {
                    FragmentKind::Before if owner == node.owner => Part::Before,
                    FragmentKind::After if owner == node.owner => Part::After,
                    _ => Part::Itself,
                };
                let named = Named { id, owner, part };
                (css, named)
            })
    }

    /// Takes note of an element in the top layer that gets a box, wherever that is.
    pub fn note_layer(&mut self, owner: NodeId) {
        self.layered.insert(owner);
    }

    /// Takes note of a new box.
    pub fn note(&mut self, id: Id, node: &BoxNode) {
        // Hardly any box has something to do with anchors.
        let is_plain = !matches!(node.content, Content::Inline(_)) && node.movers.is_empty();
        if is_plain && node.anchored.is_none() && node.css.as_ref().is_none_or(|css| !is_noted(css))
        {
            return;
        }
        for (css, named) in Self::named(id, node) {
            for name in css.get_box().anchor_name.value.0.iter() {
                let bearers = self.names.entry(name.0.clone()).or_default();
                // One that was built again in its place is the same.
                if !bearers.gone.remove(&named) && !bearers.all.contains_key(&named) {
                    bearers.added.insert(named);
                }
                self.new_names.insert(name.0.clone());
            }
            if limits_names(css) {
                let (kept, count) = self.scopes.entry(named.owner).or_insert_with(|| {
                    self.new_scopes.push(named.owner);
                    (css.clone(), 0)
                });
                *kept = css.clone();
                *count += 1;
            }
        }
        if node.anchored.is_some() {
            self.users.insert(id);
            self.new_users.push(id);
        }
    }

    /// Takes note that a box is gone, or that another one gets its id.
    pub fn forget(&mut self, id: Id, node: &BoxNode) {
        // One that never got to its place was not noted either.
        if node.fresh {
            return;
        }
        let has_any = !self.names.is_empty() || !self.scopes.is_empty();
        for (css, named) in has_any.then(|| Self::named(id, node)).into_iter().flatten() {
            for name in css.get_box().anchor_name.value.0.iter() {
                if let Some(bearers) = self.names.get_mut(&name.0)
                    && !bearers.added.remove(&named)
                {
                    bearers.gone.insert(named);
                    self.new_names.insert(name.0.clone());
                }
            }
            if limits_names(css)
                && let Some((_, count)) = self.scopes.get_mut(&named.owner)
            {
                *count -= 1;
                if *count == 0 {
                    self.scopes.remove(&named.owner);
                }
                self.old_scopes
                    .entry(named.owner)
                    .or_insert_with(|| css.clone());
            }
        }
        if let Some(anchored) = &node.anchored {
            if let (Some(kept), Some(css)) = (anchored.kept, &node.css) {
                let key = (node.owner, node.kind as u8);
                self.remembered.insert(key, (css.clone(), kept));
            }
            self.users.remove(&id);
            self.implicit.remove(&id);
            self.unwatch(id, &anchored.watched);
            self.unask(id, &anchored.asked);
        }
        self.note_moved(id);
    }

    fn watch(&mut self, user: Id, watched: &[Watched]) {
        for &Watched { id, sized } in watched {
            self.watchers.entry(id).or_default().insert(user);
            if sized {
                self.sized.entry(id).or_default().insert(user);
            }
        }
    }

    fn unwatch(&mut self, user: Id, watched: &[Watched]) {
        let remove = |all: &mut FxHashMap<Id, FxHashSet<Id>>, id| {
            if let Some(users) = all.get_mut(&id) {
                users.remove(&user);
                if users.is_empty() {
                    all.remove(&id);
                }
            }
        };
        for &Watched { id, sized } in watched {
            remove(&mut self.watchers, id);
            if sized {
                remove(&mut self.sized, id);
            }
        }
    }

    fn ask(&mut self, user: Id, asked: &[(Atom, Reach)]) {
        for (name, reach) in asked {
            let bearers = self.names.entry(name.clone()).or_default();
            bearers
                .groups
                .entry(*reach)
                .or_default()
                .askers
                .insert(user);
        }
    }

    fn unask(&mut self, user: Id, asked: &[(Atom, Reach)]) {
        for (name, reach) in asked {
            let bearers = self.names.get_mut(name);
            if let Some(group) = bearers.and_then(|bearers| bearers.groups.get_mut(reach)) {
                group.askers.remove(&user);
                if group.askers.is_empty() && group.sorted.is_empty() {
                    self.new_names.insert(name.clone());
                }
            }
        }
    }

    /// Notes that a box is somewhere else, or has other lines in it.
    pub fn note_moved(&mut self, id: Id) {
        if !self.watchers.is_empty() && self.watchers.contains_key(&id) {
            self.moved.push(id);
        }
    }

    /// Notes that a box has another size.
    pub fn note_resized(&mut self, id: Id) {
        if !self.sized.is_empty() && self.sized.contains_key(&id) {
            self.moved.push(id);
        }
    }

    /// Whether any box goes by where others are.
    pub fn is_used(&self) -> bool {
        !self.users.is_empty()
    }

    /// Whether a box has to look for its anchors again.
    pub fn have_moved(&self) -> bool {
        !self.moved.is_empty()
    }

    /// Takes over how far scrolling moves boxes, and tells whether any of them
    /// is or has an anchor.
    pub fn scroll(
        &mut self,
        shifts: FxHashMap<Shifted, vellium_types::Point>,
        principals: &Principals,
    ) -> bool {
        let old = std::mem::replace(&mut self.shifts, shifts);
        for at in old.keys().chain(self.shifts.keys()) {
            let (Shifted::Inside(owner) | Shifted::Sticky(owner)) = at;
            if old.get(at) != self.shifts.get(at)
                && let Some(id) = principals.get(owner)
                && self.watchers.contains_key(id)
            {
                self.moved.push(*id);
            }
        }
        self.have_moved()
    }

    /// Whether a name can be for other elements than before, by what limits it or
    /// by its place.
    fn is_other_scoped(&mut self, document: &Document, changes: Option<&LayoutChanges>) -> bool {
        let old = std::mem::take(&mut self.old_scopes);
        let new = std::mem::take(&mut self.new_scopes);
        let Some(changes) = changes else {
            return true;
        };
        let mut children = changes.children.values();
        let is_moved = !changes.moved.is_empty()
            || children.any(|list| !list.inserted.is_disjoint(&list.removed));
        let is_other = old.iter().any(|(owner, old)| match self.scopes.get(owner) {
            Some((new, _)) => new.get_box().anchor_scope != old.get_box().anchor_scope,
            None => document.is_connected(*owner),
        });
        // All that is in a new element is new, if nothing moved.
        let is_new = |owner: NodeId| {
            std::iter::successors(Some(owner), |&node| document.composed_parent(node)).any(|node| {
                let parent = document.composed_parent(node);
                let list = parent.and_then(|parent| changes.children.get(&parent));
                list.is_some_and(|list| list.inserted.contains(&node))
            })
        };
        let mut new = new.iter().filter(|owner| !old.contains_key(owner));
        is_moved || is_other || new.any(|&owner| !is_new(owner))
    }

    /// Puts the anchors in order for the boxes that ask for them, as far as
    /// either are new.
    pub fn prepare(
        &mut self,
        boxes: &mut Boxes,
        document: &Document,
        changes: Option<&LayoutChanges>,
        principals: &Principals,
    ) {
        self.top_layer.clear();
        self.layered.retain(|&owner| {
            let place = document.top_layer_order(owner);
            let place = place.map(|place| self.top_layer.insert(owner, place));
            place.is_some()
        });
        if self.users.is_empty() && self.names.is_empty() {
            return;
        }
        let all_again = self.is_other_scoped(document, changes);
        let scopes = &self.scopes;
        let around = |node| std::iter::successors(Some(node), |&node| document.flat_parent(node));
        let new_users = std::mem::take(&mut self.new_users);
        let again = if all_again {
            self.users.iter().copied().collect()
        } else {
            new_users
        };
        for user in again {
            let Some(node) = boxes.get(user) else {
                continue;
            };
            let owner = node.owner;
            let is_generated = is_generated(node);
            if is_generated || document.implicit_anchor(owner).is_some() {
                self.implicit.insert(user);
            }
            let node = &mut boxes[user];
            let old = self.remembered.remove(&(owner, node.kind as u8));
            if node.anchored.is_some() {
                let css = node.css.clone();
                let anchored = node.anchored.as_mut().unwrap();
                if let (Some((old, kept)), Some(css)) = (old, &css)
                    && old.get_position().position_try_fallbacks
                        == css.get_position().position_try_fallbacks
                    && kept < anchored.options.len()
                {
                    anchored.kept = Some(kept);
                }
                let first = if is_generated {
                    Some(owner)
                } else {
                    document.flat_parent(owner)
                };
                anchored.around = first
                    .into_iter()
                    .flat_map(around)
                    .map_while(|node| Some((node, document.computed_style(node)?)))
                    .take_while(|(_, css)| {
                        let display = css.get_display();
                        display.is_contents()
                            || display.outside() == DisplayOutside::Inline
                                && display.inside() == DisplayInside::Flow
                    })
                    .filter(|(_, css)| has_anchor_name(css))
                    .map(|(node, _)| node)
                    .collect();
                anchored.tree = css.as_ref().and_then(|css| {
                    document.tree_of(owner, css.get_position().position_anchor.scope)
                });
                anchored.scopes = if scopes.is_empty() {
                    Vec::new()
                } else {
                    around(owner)
                        .filter(|node| scopes.contains_key(node))
                        .collect()
                };
            }
            self.moved.push(user);
        }
        for &user in &self.implicit {
            let Some(node) = boxes.get(user) else {
                continue;
            };
            let owner = if is_generated(node) {
                Some(node.owner)
            } else {
                document.implicit_anchor(node.owner)
            };
            let now = owner.and_then(|owner| {
                Some(Named {
                    id: *principals.get(&owner)?,
                    owner,
                    part: Part::Itself,
                })
            });
            if let Some(anchored) = &mut boxes[user].anchored
                && anchored.implicit != now
            {
                anchored.implicit = now;
                self.moved.push(user);
            }
        }
        let reach = |name: &Atom, named: Named| -> Reach {
            let mut limits = around(named.owner).filter(|_| !scopes.is_empty());
            let is_limit = |node: &NodeId| {
                let scope = scopes.get(node);
                scope.is_some_and(|(css, _)| limits_name(css, name))
            };
            let css = document.computed_style(named.owner);
            let level = css.map(|css| css.get_box().anchor_name.scope);
            (
                limits.find(is_limit),
                level.and_then(|level| document.tree_of(named.owner, level)),
            )
        };
        let names = std::mem::take(&mut self.new_names);
        let names = if all_again {
            self.names.keys().cloned().collect()
        } else {
            names
        };
        for name in names {
            let Some(bearers) = self.names.get_mut(&name) else {
                continue;
            };
            bearers.update(
                all_again,
                document,
                |named| reach(&name, named),
                &mut self.moved,
            );
            if bearers.groups.is_empty() {
                self.names.remove(&name);
            }
        }
    }
}

impl Bearers {
    /// Takes over the elements that are new or gone, or puts all of them in their
    /// groups again. `moved` gets the boxes that can find another one.
    fn update(
        &mut self,
        all_again: bool,
        document: &Document,
        mut reach: impl FnMut(Named) -> Reach,
        moved: &mut Vec<Id>,
    ) {
        /// More than that are faster to sort than to put in one by one.
        const FEW: usize = 8;
        let order = |named: &Named| named.place(document);
        let is_all = all_again || self.added.len() + self.gone.len() > FEW;
        if is_all {
            for named in self.gone.drain() {
                self.all.remove(&named);
            }
            for named in self.added.drain() {
                self.all.insert(named, (None, None));
            }
            let mut sorted: FxHashMap<Reach, Vec<Named>> = FxHashMap::default();
            for (&named, own) in &mut self.all {
                *own = reach(named);
                sorted.entry(*own).or_default().push(named);
            }
            for list in sorted.values_mut().filter(|list| list.len() > 1) {
                list.sort_by_cached_key(order);
            }
            for (reach, group) in &mut self.groups {
                let new = sorted.remove(reach).unwrap_or_default();
                if group.sorted != new {
                    group.sorted = new;
                    moved.extend(&group.askers);
                }
            }
            for (reach, list) in sorted {
                self.groups.entry(reach).or_default().sorted = list;
            }
        } else {
            let gone = std::mem::take(&mut self.gone);
            for named in gone {
                if let Some(reach) = self.all.remove(&named)
                    && let Some(group) = self.groups.get_mut(&reach)
                {
                    group.sorted.retain(|&other| other != named);
                    moved.extend(&group.askers);
                }
            }
            let added = std::mem::take(&mut self.added);
            for named in added {
                let reach = reach(named);
                self.all.insert(named, reach);
                let group = self.groups.entry(reach).or_default();
                let own = (!group.sorted.is_empty()).then(|| order(&named));
                let at = own.map_or(0, |own| {
                    group.sorted.partition_point(|other| order(other) <= own)
                });
                group.sorted.insert(at, named);
                moved.extend(&group.askers);
            }
        }
        self.groups
            .retain(|_, group| !(group.askers.is_empty() && group.sorted.is_empty()));
    }
}

/// A side or a size of an anchor.
#[derive(Clone, Copy)]
enum Asked {
    /// The place of a side, for an inset of this side.
    Side(AnchorSide, PhysicalSide),
    /// A size, for a property of this axis.
    Size(AnchorSizeKeyword, bool),
}

/// Puts lengths in the place of the anchor functions in a style.
struct Resolver<'a> {
    css: &'a Css,
    /// The containing block, which percentages beside the functions are of.
    area: Size<f32>,
    answer: &'a mut dyn FnMut(&DashedIdent, Asked) -> Option<f32>,
}

const SIDES: [PhysicalSide; 4] = [
    PhysicalSide::Left,
    PhysicalSide::Right,
    PhysicalSide::Top,
    PhysicalSide::Bottom,
];

fn is_horizontal(side: PhysicalSide) -> bool {
    matches!(side, PhysicalSide::Left | PhysicalSide::Right)
}

impl Resolver<'_> {
    fn basis(&self, horizontal: bool) -> f32 {
        if horizontal {
            self.area.width
        } else {
            self.area.height
        }
    }

    /// A `calc()` with anchor functions in it. `side` is that of an inset.
    fn calc(
        &mut self,
        value: &stylo::LengthPercentage,
        side: Option<PhysicalSide>,
        horizontal: bool,
        basis: f32,
    ) -> Option<f32> {
        let stylo::UnpackedLengthPercentage::Calc(calc) = value.unpack() else {
            return None;
        };
        let answer = &mut *self.answer;
        let resolved = calc.resolve_anchors(&mut |query| {
            let length = match query {
                AnchorQuery::Side(name, of) => {
                    let side = side.filter(|&side| of.valid_for(side))?;
                    answer(name, Asked::Side(of, side))
                }
                AnchorQuery::Size(name, size) => answer(name, Asked::Size(size, horizontal)),
            };
            length.map(Length::new)
        });
        Some(resolved.ok()?.resolve(Length::new(basis)).px())
    }

    fn size_of<Fallback>(
        &mut self,
        function: &GenericAnchorSizeFunction<Fallback>,
        horizontal: bool,
    ) -> Option<f32> {
        (self.answer)(
            &function.target_element.value,
            Asked::Size(function.size, horizontal),
        )
    }

    /// `None` for one without a function.
    fn inset(
        &mut self,
        value: &stylo::InsetVal,
        side: PhysicalSide,
    ) -> Option<LengthPercentageAuto> {
        use stylo::InsetVal as Inset;
        let horizontal = is_horizontal(side);
        let (length, fallback) = match value {
            Inset::LengthPercentage(_) | Inset::Auto => return None,
            Inset::AnchorFunction(function) => {
                let name = &function.target_element.value;
                let length = if function.side.valid_for(side) {
                    (self.answer)(name, Asked::Side(function.side, side))
                } else {
                    None
                };
                (length, function.fallback.as_ref())
            }
            Inset::AnchorSizeFunction(function) => (
                self.size_of(function, horizontal),
                function.fallback.as_ref(),
            ),
            Inset::AnchorContainingCalcFunction(value) => {
                let basis = self.basis(horizontal);
                (self.calc(value, Some(side), horizontal, basis), None)
            }
        };
        Some(match (length, fallback) {
            (Some(length), _) => LengthPercentageAuto::length(length),
            (None, None) => LengthPercentageAuto::AUTO,
            (None, Some(fallback)) => match fallback {
                Inset::LengthPercentage(value) => {
                    let basis = Length::new(self.basis(horizontal));
                    LengthPercentageAuto::length(value.resolve(basis).px())
                }
                value => self
                    .inset(value, side)
                    .unwrap_or(LengthPercentageAuto::AUTO),
            },
        })
    }

    fn margin(
        &mut self,
        value: &stylo::MarginVal,
        horizontal: bool,
    ) -> Option<LengthPercentageAuto> {
        use stylo::MarginVal as Margin;
        let basis = self.area.width;
        let (length, fallback) = match value {
            Margin::LengthPercentage(_) | Margin::Auto => return None,
            Margin::AnchorSizeFunction(function) => (
                self.size_of(function, horizontal),
                function.fallback.as_ref(),
            ),
            Margin::AnchorContainingCalcFunction(value) => {
                (self.calc(value, None, horizontal, basis), None)
            }
        };
        Some(match (length, fallback) {
            (Some(length), _) => LengthPercentageAuto::length(length),
            (None, None) => LengthPercentageAuto::length(0.0),
            (None, Some(Margin::Auto)) => LengthPercentageAuto::AUTO,
            (None, Some(Margin::LengthPercentage(value))) => {
                LengthPercentageAuto::length(value.resolve(Length::new(basis)).px())
            }
            (None, Some(value)) => self
                .margin(value, horizontal)
                .unwrap_or(LengthPercentageAuto::length(0.0)),
        })
    }

    /// The length for a size, `Some(None)` for one that is `auto`, or `None` if
    /// it has no function.
    fn size(&mut self, value: &stylo::Size, horizontal: bool) -> Option<Option<f32>> {
        use stylo::Size as Value;
        let (length, fallback) = match value {
            Value::AnchorSizeFunction(function) => (
                self.size_of(function, horizontal),
                function.fallback.as_ref(),
            ),
            Value::AnchorContainingCalcFunction(value) => {
                let basis = self.basis(horizontal);
                (self.calc(&value.0, None, horizontal, basis), None)
            }
            _ => return None,
        };
        Some(match (length, fallback) {
            (Some(length), _) => Some(length.max(0.0)),
            (None, Some(Value::LengthPercentage(value))) => {
                let basis = Length::new(self.basis(horizontal));
                Some(value.0.resolve(basis).px())
            }
            (None, Some(value)) => self.size(value, horizontal).flatten(),
            (None, None) => None,
        })
    }

    fn max(&mut self, value: &stylo::MaxSize, horizontal: bool) -> Option<Option<f32>> {
        use stylo::MaxSize as Value;
        let (length, fallback) = match value {
            Value::AnchorSizeFunction(function) => (
                self.size_of(function, horizontal),
                function.fallback.as_ref(),
            ),
            Value::AnchorContainingCalcFunction(value) => {
                let basis = self.basis(horizontal);
                (self.calc(&value.0, None, horizontal, basis), None)
            }
            _ => return None,
        };
        Some(match (length, fallback) {
            (Some(length), _) => Some(length.max(0.0)),
            (None, Some(Value::LengthPercentage(value))) => {
                let basis = Length::new(self.basis(horizontal));
                Some(value.0.resolve(basis).px())
            }
            (None, Some(value)) => self.max(value, horizontal).flatten(),
            (None, None) => None,
        })
    }

    fn resolve(mut self, style: &mut Placing) {
        let pos = self.css.get_position();
        let insets = [&pos.left, &pos.right, &pos.top, &pos.bottom];
        let own = &mut style.inset;
        let targets = [&mut own.left, &mut own.right, &mut own.top, &mut own.bottom];
        for ((value, side), target) in insets.into_iter().zip(SIDES).zip(targets) {
            if let Some(length) = self.inset(value, side) {
                *target = length;
            }
        }
        let css = self.css.get_margin();
        let margins = [
            &css.margin_left,
            &css.margin_right,
            &css.margin_top,
            &css.margin_bottom,
        ];
        let own = &mut style.margin;
        let targets = [&mut own.left, &mut own.right, &mut own.top, &mut own.bottom];
        for ((value, side), target) in margins.into_iter().zip(SIDES).zip(targets) {
            if let Some(length) = self.margin(value, is_horizontal(side)) {
                *target = length;
            }
        }
        let auto = LengthPercentageAuto::AUTO;
        if let Some(width) = self.size(&pos.width, true) {
            style.size.width = width.map_or(Dimension::AUTO, Dimension::length);
        }
        if let Some(height) = self.size(&pos.height, false) {
            style.size.height = height.map_or(Dimension::AUTO, Dimension::length);
        }
        if let Some(width) = self.size(&pos.min_width, true) {
            style.min_size.width = width.map_or(auto, LengthPercentageAuto::length);
        }
        if let Some(height) = self.size(&pos.min_height, false) {
            style.min_size.height = height.map_or(auto, LengthPercentageAuto::length);
        }
        if let Some(width) = self.max(&pos.max_width, true) {
            style.max_size.width = width.map_or(auto, LengthPercentageAuto::length);
        }
        if let Some(height) = self.max(&pos.max_height, false) {
            style.max_size.height = height.map_or(auto, LengthPercentageAuto::length);
        }
    }
}

/// The place of a side of an anchor, along the axis of an inset.
fn place_of_side(
    anchor: Rect<f32>,
    side: AnchorSide,
    of: PhysicalSide,
    cb: WritingMode,
    own: WritingMode,
) -> f32 {
    use AnchorSideKeyword as K;
    let horizontal = is_horizontal(of);
    let (first, last) = if horizontal {
        (anchor.left, anchor.right)
    } else {
        (anchor.top, anchor.bottom)
    };
    let (start, end) = if horizontal && !cb.is_bidi_ltr() {
        (last, first)
    } else {
        (first, last)
    };
    let (self_start, self_end) = if horizontal && !own.is_bidi_ltr() {
        (last, first)
    } else {
        (first, last)
    };
    let is_first = matches!(of, PhysicalSide::Left | PhysicalSide::Top);
    match side {
        GenericAnchorSide::Percentage(part) => start + (end - start) * part.0,
        GenericAnchorSide::Keyword(keyword) => match keyword {
            K::Inside => {
                if is_first {
                    first
                } else {
                    last
                }
            }
            K::Outside => {
                if is_first {
                    last
                } else {
                    first
                }
            }
            K::Left | K::Top => first,
            K::Right | K::Bottom => last,
            K::Start => start,
            K::End => end,
            K::SelfStart => self_start,
            K::SelfEnd => self_end,
            K::Center => (first + last) / 2.0,
        },
    }
}

/// The part of the containing block that `position-area` picks along one axis.
fn part_of(track: PositionAreaTrack, around: [f32; 2], anchor: [f32; 2]) -> [f32; 2] {
    let lines = [
        around[0].min(anchor[0]),
        anchor[0],
        anchor[1],
        around[1].max(anchor[1]),
    ];
    let tracks = track as u8;
    let first = tracks.trailing_zeros() as usize;
    let last = (8 - tracks.leading_zeros()) as usize;
    [lines[first], lines[last]]
}

fn writing_mode(css: Option<&Css>, direction: Direction) -> WritingMode {
    let mode = css.map_or(WritingMode::horizontal_tb(), |css| css.writing_mode);
    if mode.is_bidi_ltr() == !direction.is_rtl() {
        return mode;
    }
    // The viewport has that of the root element.
    if direction.is_rtl() {
        WritingMode::RTL | WritingMode::INLINE_REVERSED
    } else {
        WritingMode::horizontal_tb()
    }
}

fn edges_of(area: OofPositioningArea) -> Rect<f32> {
    Rect {
        left: area.offset.x,
        right: area.offset.x + area.size.width,
        top: area.offset.y,
        bottom: area.offset.y + area.size.height,
    }
}

/// A box in one of its options.
struct Tried {
    placing: Placing,
    place: AnchoredPlace,
    beside: bool,
    lacks: bool,
}

/// The border box of an anchor, and whether anything shows of it.
struct Found {
    rect: Rect<f32>,
    shows: bool,
}

/// Whether a box clips what sticks out of it.
fn clips(node: &BoxNode) -> bool {
    let overflow = node.style.overflow;
    overflow.x != Overflow::Visible
        || overflow.y != Overflow::Visible
        || node.css.as_ref().is_some_and(|css| paint_containment(css))
}

/// Whether one out-of-flow box of a container is placed before another.
type IsBefore<'a> = &'a dyn Fn(Id) -> bool;

impl BoxTree<'_> {
    /// How far a box is from where the layout has it in `around`, which can
    /// be scrolled.
    fn shift(&self, id: Id, around: Option<Id>) -> vellium_types::Point {
        let shifts = &self.anchors.shifts;
        let mut shift = vellium_types::Point::default();
        if shifts.is_empty() {
            return shift;
        }
        let node = &self[id];
        if node.style.position == taffy::Position::Sticky
            && let Some(by) = shifts.get(&Shifted::Sticky(node.owner))
        {
            shift = *by;
        }
        if let Some(around) = around.map(|id| &self[id])
            && (around.kind == FragmentKind::Viewport || scrolls(&around.style))
            && let Some(by) = shifts.get(&Shifted::Inside(around.owner))
        {
            shift = shift.offset(*by);
        }
        shift
    }

    /// The border box of an anchor in the space of the box that contains
    /// `user`, if that one can go by it. `passed` gets the boxes that move it.
    fn anchor_rect(
        &self,
        named: Named,
        follows: bool,
        user: Id,
        container: Id,
        is_before: IsBefore<'_>,
        passed: &mut Vec<Watched>,
    ) -> Option<Found> {
        let node = self.boxes.get(named.id)?;
        let mut css = node.css.as_ref();
        let placing = self.anchors.placing.as_ref();
        let mut rect = match &node.content {
            _ if let Some(placing) = placing.filter(|one| one.paragraph == named.id) => {
                let mut anchors = placing.anchors.iter();
                anchors.find(|(owner, _)| *owner == named.owner)?.1
            }
            Content::Inline(inline) => {
                let mut relatives = inline.relatives.iter();
                let relative = relatives.find(|one| one.mover.owner == named.owner)?;
                css = Some(&relative.mover.css);
                let basis = node.asked.as_ref()?.input.parent_size.width;
                relative.bounds(basis, &self.calcs)?
            }
            // The box is laid out before the size of its container is known.
            _ if named.id == container => return None,
            _ => {
                let Size { width, height } = node.layout.size;
                let mut rect = Rect {
                    left: 0.0,
                    top: 0.0,
                    right: width,
                    bottom: height,
                };
                if node.owner != named.owner {
                    // A block in an inline box takes up a line of that. Without any
                    // area it adds nothing.
                    if width.min(height) <= 0.0 {
                        rect = Rect::ZERO;
                    } else if let Some(asked) = &node.asked
                        && let Some(line) = asked.input.parent_size.width
                    {
                        let margin = node.layout.margin;
                        let is_rtl = node
                            .parent
                            .is_some_and(|id| self[id].style.direction.is_rtl());
                        rect.left = if is_rtl {
                            width + margin.right - line
                        } else {
                            -margin.left
                        };
                        rect.right = rect.left + line;
                    }
                }
                rect
            }
        };
        let mut shows = css.is_none_or(|css| *css.get_visibility() == Visibility::Visible);
        let is_empty = rect.right <= rect.left || rect.bottom <= rect.top;
        let mut shown = rect;
        let is_fixed = |id: Id| self[id].style.position == taffy::Position::Fixed;
        let mut id = named.id;
        while id != container {
            if id == user {
                return None;
            }
            let node = &self[id];
            // The size of the anchor counts, and that of what clips or transforms it.
            passed.push(Watched {
                id,
                sized: id == named.id || clips(node) || is_transformed(node),
            });
            shows &= !node
                .anchored
                .as_ref()
                .is_some_and(|anchored| anchored.hidden);
            let around = if !node.style.position.is_out_of_flow() {
                self.boxes.layout_parent(id)?
            } else {
                node.containing
                    .filter(|&around| around != container || is_before(id))?
            };
            if let Some(css) = node.css.as_ref().filter(|_| is_transformed(node)) {
                let Size { width, height } = node.layout.size;
                let border = vellium_types::Size { width, height };
                rect = transformed(css, border, rect);
                shown = transformed(css, border, shown);
            }
            let by = self.moved_by(id);
            let mut offset = Point {
                x: node.layout.location.x + by.x,
                y: node.layout.location.y + by.y,
            };
            if follows {
                // What scrolls the user as well moves both.
                let is_window = self[around].kind == FragmentKind::Viewport;
                let scrolls_both =
                    around == container && !(is_window && is_fixed(user) && !is_fixed(id));
                let is_scrolled = !(scrolls_both || is_window && is_fixed(id));
                let shift = self.shift(id, is_scrolled.then_some(around));
                offset.x += shift.x;
                offset.y += shift.y;
            }
            rect = moved(rect, offset);
            shown = moved(shown, offset);
            if around != container && clips(&self[around]) {
                let Size { width, height } = self[around].layout.size;
                let border = self[around].layout.border;
                shown = Rect {
                    left: shown.left.max(border.left),
                    right: shown.right.min(width - border.right),
                    top: shown.top.max(border.top),
                    bottom: shown.bottom.min(height - border.bottom),
                };
                let room = (shown.right - shown.left).min(shown.bottom - shown.top);
                shows &= room > 0.0 || is_empty && room == 0.0;
            }
            id = around;
        }
        // The container places the box again if it changes itself, but not if
        // it scrolls.
        passed.push(Watched {
            id: container,
            sized: false,
        });
        Some(Found { rect, shows })
    }

    /// Which of the elements with a name a box can find.
    fn reach_of(&self, anchored: &Anchored, name: &Atom) -> Reach {
        let limits = |scope: &NodeId| {
            let found = self.anchors.scopes.get(scope);
            found.is_some_and(|(css, _)| limits_name(css, name))
        };
        let limit = anchored.scopes.iter().copied().find(limits);
        (limit, anchored.tree)
    }

    /// The anchor with a name, or the default one without, that a box can use.
    fn find_anchor(
        &self,
        wanted: &Wanted,
        user: Id,
        anchored: &Anchored,
        container: Id,
        is_before: IsBefore<'_>,
        passed: &mut Vec<Watched>,
    ) -> Option<Found> {
        let mut find = |named: Named| {
            // The box around it that the container placed can go on after it.
            let is_before = &|id| {
                is_before(id)
                    && (!anchored.is_late
                        || self.top_layer_place(user).is_some()
                        || anchored.around.contains(&named.owner)
                        || self.boxes.comes_before(named.id, user))
            };
            let before = passed.len();
            let found = self.anchor_rect(named, wanted.follows, user, container, is_before, passed);
            if found.is_none() {
                passed.truncate(before);
            }
            found
        };
        let Some(name) = &wanted.name else {
            return find(anchored.implicit?);
        };
        let bearers = self.anchors.names.get(name)?;
        let group = bearers.groups.get(&self.reach_of(anchored, name))?;
        // An inline element can be in more than one box.
        let mut parts = group.sorted.chunk_by(|a, b| a.is_same(*b)).rev();
        parts.find_map(|parts| {
            let mut found = parts
                .iter()
                .filter_map(|&named| Some((named.id, find(named)?)));
            let first = found.next()?;
            // Parts without any area only count if there is nothing else, and then
            // the last one does. They are in no order here.
            let is_empty = |rect: Rect<f32>| rect.left >= rect.right || rect.top >= rect.bottom;
            let (_, all) = found.fold(first, |(id, all), (other, part)| {
                let shows = all.shows || part.shows;
                let is_other = match (is_empty(all.rect), is_empty(part.rect)) {
                    (false, false) => {
                        let rect = all.rect.union(part.rect);
                        return (id, Found { rect, shows });
                    }
                    (true, true) => self.boxes.comes_before(id, other),
                    (is_empty, _) => is_empty,
                };
                let (id, rect) = if is_other {
                    (other, part.rect)
                } else {
                    (id, all.rect)
                };
                (id, Found { rect, shows })
            });
            Some(all)
        })
    }

    /// A containing block that goes on as far as what is in the flow in it, if it
    /// scrolls.
    fn scrolled_area(&self, container: Id, area: OofPositioningArea) -> OofPositioningArea {
        let node = &self[container];
        let is_window = node.kind == FragmentKind::Viewport;
        let flow = match node.content {
            Content::Container if !is_window && scrolls(&node.style) => node.flow,
            _ if is_window => {
                let children = node.children.iter().map(|&id| &self[id]);
                let in_flow = children.filter(|child| !child.style.position.is_out_of_flow());
                in_flow.fold(Rect::ZERO, |flow, child| {
                    let Point { x, y } = child.layout.location;
                    flow.union(Rect {
                        left: x,
                        right: x + child.layout.size.width,
                        top: y,
                        bottom: y + child.layout.size.height,
                    })
                })
            }
            _ => return area,
        };
        let left = flow.left.min(0.0);
        let top = flow.top.min(0.0);
        OofPositioningArea {
            size: Size {
                width: flow.right.max(area.size.width) - left,
                height: flow.bottom.max(area.size.height) - top,
            },
            offset: Point {
                x: area.offset.x + left,
                y: area.offset.y + top,
            },
        }
    }

    /// The part of a grid that is the containing block of a box, or all of it.
    fn area_in_grid(
        &self,
        user: Id,
        container: Id,
        area: OofPositioningArea,
        direction: Direction,
    ) -> OofPositioningArea {
        let taffy::DetailedLayoutInfo::Grid(grid) = &self[container].details else {
            return area;
        };
        let style = &self[user].style;
        let (row, column) = (style.grid_row.clone(), style.grid_column.clone());
        let cell = grid.resolve_absolute_grid_area(row, column, direction, edges_of(area));
        OofPositioningArea {
            size: Size {
                width: cell.right - cell.left,
                height: cell.bottom - cell.top,
            },
            offset: Point {
                x: cell.left,
                y: cell.top,
            },
        }
    }

    /// The style and the place for one of the options.
    #[allow(clippy::too_many_arguments)]
    fn try_option(
        &self,
        user: Id,
        css: &Css,
        own_placing: &Placing,
        mut placing: Placing,
        container: Id,
        areas: [(OofPositioningArea, Rect<f32>); 2],
        flow: Rect<f32>,
        direction: Direction,
        find: &mut dyn FnMut(Wanted) -> Option<Rect<f32>>,
    ) -> Tried {
        let pos = css.get_position();
        let has_area = !pos.position_area.is_none();
        let default = match &pos.position_anchor.value {
            PositionAnchorKeyword::Ident(name) => Some(Some(&name.0)),
            PositionAnchorKeyword::Auto => Some(None),
            PositionAnchorKeyword::Normal if has_area => Some(None),
            _ => None,
        };
        let cb = writing_mode(self[container].css.as_ref(), direction);
        let own = css.writing_mode;
        let anchor = default.and_then(|name| {
            find(Wanted {
                name: name.cloned(),
                follows: true,
            })
        });
        // A box in a part of the container can still go on in all of that.
        let (area, limit) = areas[usize::from(anchor.is_some())];
        let around = edges_of(area);
        let mut place = AnchoredPlace {
            area,
            limit,
            center: Point { x: None, y: None },
        };
        let centers = [pos.justify_self.0, pos.align_self.0]
            .map(|align| align.value() == AlignFlags::ANCHOR_CENTER);
        let anchor = anchor.filter(|_| has_area || centers != [false; 2]);
        let mut aligned = [pos.justify_self.0, pos.align_self.0];
        let in_area = has_area && anchor.is_some();
        // Whether a box is aligned by the area that it is in.
        let mut by_area = [false; 2];
        if in_area && let Some(anchor) = anchor {
            let physical = pos.position_area.to_physical(cb, own);
            let track = |keyword: PositionAreaKeyword| {
                keyword.track().unwrap_or(PositionAreaTrack::SpanAll)
            };
            let [left, right] = part_of(
                track(physical.first),
                [around.left, around.right],
                [anchor.left, anchor.right],
            );
            let [top, bottom] = part_of(
                track(physical.second),
                [around.top, around.bottom],
                [anchor.top, anchor.bottom],
            );
            place.area = OofPositioningArea {
                size: Size {
                    width: right - left,
                    height: bottom - top,
                },
                offset: Point { x: left, y: top },
            };
            let normal =
                |align: AlignFlags| matches!(align.value(), AlignFlags::AUTO | AlignFlags::NORMAL);
            let keywords = [
                (physical.first, LogicalAxis::Inline),
                (physical.second, LogicalAxis::Block),
            ];
            for ((align, by_area), (keyword, axis)) in
                aligned.iter_mut().zip(&mut by_area).zip(keywords)
            {
                if normal(*align)
                    && let Some(own) = keyword.to_self_alignment(axis, &cb)
                {
                    *align = own;
                    *by_area = true;
                }
            }
            // It stays in all that scrolls, also if it is fixed, unless it has
            // its center by the anchor.
            let [x, y] = aligned.map(|align| align.value() == AlignFlags::ANCHOR_CENTER);
            if !x {
                (place.limit.left, place.limit.right) = (flow.left, flow.right);
            }
            if !y {
                (place.limit.top, place.limit.bottom) = (flow.top, flow.bottom);
            }
        }
        let area = place.area;
        let mut beside = anchor.is_some();
        let mut lacks = anchor.is_none() && (has_area || centers != [false; 2]);
        let mut answer = |name: &DashedIdent, asked: Asked| {
            let before = std::mem::replace(&mut lacks, true);
            let name = if name.0.is_empty() {
                default?
            } else {
                Some(&name.0)
            };
            let wanted = Wanted {
                name: name.cloned(),
                follows: default == Some(name),
            };
            let anchor = find(wanted);
            // As in Chromium, a side of another anchor can be missing.
            let is_other = matches!(asked, Asked::Side(..)) && default != Some(name);
            lacks = before || anchor.is_none() && !is_other;
            let anchor = anchor?;
            Some(match asked {
                Asked::Side(side, of) => {
                    beside |= default == Some(name);
                    let place = place_of_side(anchor, side, of, cb, own);
                    match of {
                        PhysicalSide::Left => place - area.offset.x,
                        PhysicalSide::Right => area.offset.x + area.size.width - place,
                        PhysicalSide::Top => place - area.offset.y,
                        PhysicalSide::Bottom => area.offset.y + area.size.height - place,
                    }
                }
                Asked::Size(size, horizontal) => {
                    use AnchorSizeKeyword as K;
                    let horizontal = match size {
                        K::None => horizontal,
                        K::Width | K::Inline | K::SelfInline => true,
                        K::Height | K::Block | K::SelfBlock => false,
                    };
                    if horizontal {
                        anchor.right - anchor.left
                    } else {
                        anchor.bottom - anchor.top
                    }
                }
            })
        };
        Resolver {
            css,
            area: area.size,
            answer: &mut answer,
        }
        .resolve(&mut placing);
        if self[user].gutter != Edges::default()
            && self[user].style.box_sizing == BoxSizing::ContentBox
        {
            let Edges {
                left,
                right,
                bottom,
                ..
            } = self[user].gutter;
            let gutter = Size {
                width: left + right,
                height: bottom,
            };
            placing.leave_out(gutter, own_placing, area.size, &self.calcs);
        }
        let is_centered = aligned.map(|align| align.value() == AlignFlags::ANCHOR_CENTER);
        if anchor.is_some() {
            let Placing { inset, margin, .. } = &mut placing;
            let axes = [
                (
                    [&mut inset.left, &mut inset.right],
                    [&mut margin.left, &mut margin.right],
                ),
                (
                    [&mut inset.top, &mut inset.bottom],
                    [&mut margin.top, &mut margin.bottom],
                ),
            ];
            for (axis, (inset, margin)) in axes.into_iter().enumerate() {
                if !in_area && !is_centered[axis] {
                    continue;
                }
                let zero = |edge: &mut LengthPercentageAuto| {
                    let is_auto = edge.is_auto();
                    if is_auto {
                        *edge = LengthPercentageAuto::length(0.0);
                    }
                    is_auto
                };
                margin.into_iter().for_each(|edge| _ = zero(edge));
                let sides = match axis {
                    0 => [AlignFlags::LEFT, AlignFlags::RIGHT],
                    _ => [AlignFlags::START, AlignFlags::END],
                };
                // With one inset a box goes to that side by itself.
                match inset.map(zero) {
                    [false, true] if by_area[axis] => aligned[axis] = AlignFlags::UNSAFE | sides[0],
                    [true, false] if by_area[axis] => aligned[axis] = AlignFlags::UNSAFE | sides[1],
                    _ => {}
                }
            }
        }
        if let Some(anchor) = anchor {
            let [x, y] = aligned.map(|align| align.value() == AlignFlags::ANCHOR_CENTER);
            place.center = Point {
                x: x.then_some((anchor.left + anchor.right) / 2.0),
                y: y.then_some((anchor.top + anchor.bottom) / 2.0),
            };
        }
        for (align, target) in aligned.into_iter().zip([
            (&mut placing.justify_self, direction.is_rtl()),
            (&mut placing.align_self, false),
        ]) {
            let (target, rtl) = target;
            *target = item_alignment(align, rtl);
        }
        Tried {
            placing,
            place,
            beside,
            lacks,
        }
    }

    /// Finds the place of an out-of-flow box, whose style is then without
    /// anchor functions.
    pub fn place_anchored(
        &mut self,
        container: Id,
        candidate: &OofCandidate,
        is_late: bool,
        area: OofPositioningArea,
        direction: Direction,
        overflow: Point<Overflow>,
    ) -> Option<AnchoredPlace> {
        let user = candidate.node;
        // Those after it can go by its place.
        self[user].containing = Some(container);
        let node = &mut self[user];
        if node.containing_inline.is_some() {
            node.containing_inline = None;
        }
        // To take from a box that has none would make room for one.
        node.anchored.as_ref()?;
        let mut anchored = node.anchored.take()?;
        anchored.is_late = is_late;
        let scrolled = self.scrolled_area(container, area);
        let flow = edges_of(scrolled);
        let is_fixed = self[user].style.position == taffy::Position::Fixed;
        let is_window = self[container].kind == FragmentKind::Viewport;
        let anchored_area = if is_fixed && is_window {
            area
        } else {
            scrolled
        };
        // The second is for a box with a default anchor.
        let areas = [area, anchored_area].map(|area| {
            (
                self.area_in_grid(user, container, area, direction),
                edges_of(area),
            )
        });
        let own = Placing::of(&self[user].style);
        let gutter = self[user].gutter;
        let basis = |place| Basis {
            at: candidate.static_position,
            own: own.clone(),
            areas,
            flow,
            direction,
            overflow,
            gutter,
            place,
        };
        // Often only another box of the container changed.
        if let Some(old) = &anchored.basis
            && self[user].cache.full.is_some()
            && *old == basis(old.place)
            && !self.finds_others_with(user, &anchored, container, &|id| {
                self.is_placed_before(id, user)
            })
        {
            let place = old.place;
            self[user].anchored = Some(anchored);
            self.return_to_place(user);
            self.anchors.placed.push(user);
            return Some(place);
        }
        self.anchors.unwatch(user, &anchored.watched);
        self.anchors.unask(user, &anchored.asked);
        let mut passed = Vec::new();
        let mut found: Vec<(Wanted, Option<Rect<f32>>)> = Vec::new();
        let first = &anchored.options[0].1;
        let tried: Vec<Tried> = anchored
            .options
            .iter()
            .map(|(css, new)| {
                let mut placing = own.clone();
                placing.overlay(first, new);
                let mut find = |wanted: Wanted| {
                    if let Some((_, rect)) = found.iter().find(|(own, _)| *own == wanted) {
                        return *rect;
                    }
                    let before = &|id| self.is_placed_before(id, user);
                    let anchor =
                        self.find_anchor(&wanted, user, &anchored, container, before, &mut passed);
                    let rect = anchor.map(|anchor| anchor.rect);
                    found.push((wanted, rect));
                    rect
                };
                self.try_option(
                    user, css, &own, placing, container, areas, flow, direction, &mut find,
                )
            })
            .collect();
        passed.sort_unstable_by_key(|one| (usize::from(one.id), !one.sized));
        passed.dedup_by_key(|one| one.id);
        self.anchors.watch(user, &passed);
        let names = found.iter().filter_map(|(wanted, _)| wanted.name.as_ref());
        anchored.asked = names
            .map(|name| (name.clone(), self.reach_of(&anchored, name)))
            .collect();
        self.anchors.ask(user, &anchored.asked);
        anchored.watched = passed;
        anchored.found = found;
        let css = anchored.options[0].0.get_position();
        let (order, visibility) = (css.position_try_order, css.position_visibility);
        let kept = anchored.kept;
        self[user].anchored = Some(anchored);
        let chosen = self.choose(candidate, &tried, kept, order, direction, overflow);
        let sticks_out = visibility.contains(PositionVisibility::NO_OVERFLOW)
            && !self
                .try_place(candidate, &tried[chosen], direction, overflow)
                .0;
        let Tried {
            placing,
            place,
            beside,
            lacks,
        } = &tried[chosen];
        self.take_placing(user, placing);
        let resolve = |edge: LengthPercentageAuto, basis| {
            edge.resolve_to_option(basis, |calc, basis| self.calcs.resolve(calc, basis))
        };
        let insets = Rect {
            left: resolve(placing.inset.left, place.area.size.width),
            right: resolve(placing.inset.right, place.area.size.width),
            top: resolve(placing.inset.top, place.area.size.height),
            bottom: resolve(placing.inset.bottom, place.area.size.height),
        };
        self.anchors.placed.push(user);
        let anchored = self[user].anchored.as_mut().expect("an anchored box");
        anchored.chosen = chosen;
        anchored.beside = *beside;
        anchored.lacks = *lacks;
        anchored.sticks_out = sticks_out;
        anchored.area = Some(place.area.size);
        anchored.insets = insets;
        anchored.basis = Some(basis(*place));
        Some(*place)
    }

    /// Gives a box the style for a place, until `leave_place`.
    fn take_placing(&mut self, id: Id, new: &Placing) {
        let BoxNode {
            rare, style, cache, ..
        } = &mut self[id];
        let rare = rare.as_deref_mut();
        let Some(anchored) = rare.and_then(|rare| rare.anchored.as_mut()) else {
            return;
        };
        let style = Rc::make_mut(style);
        anchored.own.get_or_insert_with(|| Placing::of(style));
        if anchored.placed.as_ref() != Some(new) {
            anchored.placed = Some(new.clone());
            cache.clear();
        }
        new.give(style);
    }

    /// Gives a box the style that it was placed with, to lay it out again.
    pub fn return_to_place(&mut self, id: Id) {
        let anchored = self[id].anchored.as_ref();
        if let Some(placed) = anchored.and_then(|anchored| anchored.placed.clone()) {
            self.take_placing(id, &placed);
        }
    }

    /// Gives a box its own style back.
    pub fn leave_place(&mut self, id: Id) {
        let node = &mut self[id];
        if let Some(own) = node
            .anchored
            .as_mut()
            .and_then(|anchored| anchored.own.take())
        {
            own.give(Rc::make_mut(&mut node.style));
        }
    }

    /// Lays a box out with one of its options, and gives back whether it is
    /// inside its area and how large that is.
    fn try_place(
        &mut self,
        candidate: &OofCandidate,
        option: &Tried,
        direction: Direction,
        overflow: Point<Overflow>,
    ) -> (bool, Size<f32>) {
        // Positions are whole parts of this in Chromium.
        const UNIT: f32 = 1.0 / 64.0;
        self.take_placing(candidate.node, &option.placing);
        let (layout, area) =
            taffy::try_oof_place(self, *candidate, &option.place, direction, overflow);
        let Point { x, y } = layout.location;
        let is_inside = x - layout.margin.left >= area.left - UNIT
            && x + layout.size.width + layout.margin.right <= area.right + UNIT
            && y - layout.margin.top >= area.top - UNIT
            && y + layout.size.height + layout.margin.bottom <= area.bottom + UNIT;
        (
            is_inside,
            Size {
                width: area.right - area.left,
                height: area.bottom - area.top,
            },
        )
    }

    /// The option it had if the box is inside its area with that, or else the
    /// first with which it is. If there is none, it stays as it was.
    fn choose(
        &mut self,
        candidate: &OofCandidate,
        tried: &[Tried],
        kept: Option<usize>,
        order: PositionTryOrder,
        direction: Direction,
        overflow: Point<Overflow>,
    ) -> usize {
        if tried.len() == 1 {
            return 0;
        }
        let kept = kept.unwrap_or(0);
        let mut try_place =
            |index: usize| self.try_place(candidate, &tried[index], direction, overflow);
        if order.is_normal() {
            let mut all = std::iter::once(kept).chain(0..tried.len());
            return all.find(|&index| try_place(index).0).unwrap_or(kept);
        }
        let mut fits: Vec<_> = (0..tried.len())
            .map(|index| {
                let (is_inside, area) = try_place(index);
                let room = match order {
                    PositionTryOrder::MostWidth | PositionTryOrder::MostInlineSize => area.width,
                    _ => area.height,
                };
                (index, is_inside, room)
            })
            .collect();
        fits.sort_by(|a, b| b.2.total_cmp(&a.2));
        fits.iter()
            .find(|(_, is_inside, _)| *is_inside)
            .map_or(kept, |&(index, ..)| index)
    }

    /// Lays the boxes out again whose anchors moved, as long as those move
    /// others in turn. `lay_out` lays out the root, which boxes further down can
    /// need as well.
    pub fn settle_anchors(&mut self, lay_out: impl Fn(&mut Self)) {
        // Anchored boxes that are anchors settle one after the other.
        for _ in 0..16 {
            let mut users = Vec::new();
            for id in std::mem::take(&mut self.anchors.moved) {
                if let Some(own) = self.anchors.watchers.get(&id) {
                    users.extend(own);
                }
                if self.anchors.users.contains(&id) {
                    users.push(id);
                }
            }
            users.sort_unstable_by_key(|&id| usize::from(id));
            users.dedup();
            self.anchors.placed.extend(&users);
            let mut containers = FxHashMap::<Id, FxHashMap<Id, usize>>::default();
            let mut again = Vec::new();
            for user in users {
                let Some(container) = self.boxes.get(user).and_then(|node| node.containing) else {
                    continue;
                };
                if self.boxes.get(container).is_none() {
                    continue;
                }
                let order = containers.entry(container).or_insert_with(|| {
                    let hoisted = self[container].hoisted.iter();
                    hoisted
                        .enumerate()
                        .map(|(place, &id)| (id, place))
                        .collect()
                });
                if self.finds_others(user, container, order) {
                    again.push((self.boxes.depth(container), usize::from(container)));
                }
            }
            again.sort_unstable();
            again.dedup();
            if again.is_empty() {
                break;
            }
            for (_, id) in again {
                self.absorb(&[Id::from(id)]);
            }
            lay_out(self);
        }
        self.anchors.moved.clear();
    }

    /// Has the boxes that were placed keep the fallbacks that they ended up with,
    /// and hides those that go with an anchor that is out of sight.
    pub fn finish_anchored(&mut self, keeps: bool) {
        self.anchors.remembered.clear();
        let mut pending = std::mem::take(&mut self.anchors.placed);
        while let Some(id) = pending.pop() {
            let Some(anchored) = self.boxes.get(id).and_then(|node| node.anchored.as_ref()) else {
                continue;
            };
            let kept = (keeps && anchored.has_fallbacks()).then_some(anchored.chosen);
            let css = anchored.options[0].0.get_position();
            let visibility = css.position_visibility;
            let hidden = anchored.sticks_out
                || anchored.lacks && visibility.contains(PositionVisibility::ANCHOR_VALID)
                || anchored.beside
                    && visibility.contains(PositionVisibility::ANCHOR_VISIBLE)
                    && !self.shows_anchor(id, anchored);
            let anchored = self[id].anchored.as_mut().expect("an anchored box");
            anchored.kept = kept;
            if std::mem::replace(&mut anchored.hidden, hidden) != hidden {
                self.boxes.mark_stale(id);
                // It can be an anchor itself, or have some in it.
                if let Some(users) = self.anchors.watchers.get(&id) {
                    pending.extend(users);
                }
            }
        }
    }

    /// Whether anything shows of the default anchor of a box, as far as it is
    /// clipped where the box is not.
    fn shows_anchor(&self, user: Id, anchored: &Anchored) -> bool {
        let Some(container) = self[user].containing else {
            return true;
        };
        let default = anchored.found.iter().find(|(wanted, _)| wanted.follows);
        let Some((wanted, Some(_))) = default else {
            return true;
        };
        let passed = &mut Vec::new();
        let is_before = &|id| self.is_placed_before(id, user);
        self.find_anchor(wanted, user, anchored, container, is_before, passed)
            .is_none_or(|anchor| anchor.shows)
    }

    /// Whether a box would find its anchors elsewhere than when it was placed.
    fn finds_others(&self, user: Id, container: Id, order: &FxHashMap<Id, usize>) -> bool {
        let Some(anchored) = &self[user].anchored else {
            return false;
        };
        let own = order.get(&user);
        self.finds_others_with(user, anchored, container, &|id| order.get(&id) < own)
    }

    fn finds_others_with(
        &self,
        user: Id,
        anchored: &Anchored,
        container: Id,
        is_before: IsBefore<'_>,
    ) -> bool {
        anchored.found.iter().any(|(wanted, rect)| {
            let passed = &mut Vec::new();
            let anchor = self.find_anchor(wanted, user, anchored, container, is_before, passed);
            // Boxes that are new on the way to it have to be watched as well.
            let is_new = |one: &Watched| {
                let mut watched = anchored.watched.iter();
                !watched.any(|own| own.id == one.id && own.sized >= one.sized)
            };
            anchor.map(|anchor| anchor.rect) != *rect || passed.iter().any(is_new)
        })
    }

    /// Whether a container places a box before another one. It can still have the
    /// place that an earlier layout gave it.
    fn is_placed_before(&self, id: Id, other: Id) -> bool {
        // What is in a box of the top layer comes right after that.
        let layer = |id| {
            let mut around = std::iter::successors(Some(id), |&id| self[id].parent);
            around.find_map(|id| self.top_layer_place(id))
        };
        let layers = match self.anchors.top_layer.is_empty() {
            true => [None; 2],
            false => [layer(id), layer(other)],
        };
        layers[0] < layers[1] || layers[0] == layers[1] && self.boxes.comes_before(id, other)
    }

    /// The place of a box in the top layer. Those come after the others, which
    /// can so be their anchors.
    pub fn top_layer_place(&self, id: Id) -> Option<u32> {
        let layers = &self.anchors.top_layer;
        if layers.is_empty() || is_generated(&self[id]) {
            return None;
        }
        layers.get(&self[id].owner).copied()
    }
}
